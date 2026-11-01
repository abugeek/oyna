//! A viewer's session against the real engine, with no display and no GPU.
//!
//! This is the wire check for the Mac host that can run on a locked screen, over
//! SSH, or in CI: `crates/host`'s real session loop, admission, capabilities,
//! OYN1 framing and input dispatch run unchanged, while the display backend is
//! `host-macos`'s clip replayer and the input backend records instead of posting
//! CGEvent. The only thing stubbed is the operating system's pixels.
//!
//! It asserts the bytes a viewer sees: a successful hello acknowledgement with
//! the clamped geometry, a capabilities JSON naming the negotiated codec, at
//! least five video packets whose first one carries the clip's keyframe
//! Annex-B/NAL bytes verbatim, a pong that echoes the client's timestamp, and
//! pointer/key events arriving at the input backend.

#![cfg(target_os = "macos")]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oyna_host_engine::{EngineConfig, InputSink, InputSource, run_with_shutdown};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::backend::mac_backends;
use oyna_host_macos::mock::{ClipFrame, MockDisplaySource};
use oyna_host_macos::prompter::PromptSwitches;
use oyna_protocol::{
    HEADER_SIZE, Hello, HelloAck, TYPE_ACK, TYPE_CAPABILITIES, TYPE_PONG, TYPE_VIDEO,
    decode_header, key_packet, mouse_packet, ping_packet, video::VideoFrame,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

/// A keyframe carrying SPS, PPS and an IDR slice, and two delta frames.
fn clip() -> Vec<ClipFrame> {
    vec![
        ClipFrame {
            keyframe: true,
            data: vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80, 0, 0, 0, 1,
                0x65, 0x88, 0x84,
            ],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x02],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x04],
        },
    ]
}

/// A port nothing is bound to, for the engine to take.
fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
    listener.local_addr().expect("local addr").port()
}

fn config(port: u16, view_only: bool) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 60,
        bitrate_kbps: 8_000,
        monitor: 0,
        max_viewers: 2,
        require_consent: false,
        view_only,
        headless: false,
        opus: false,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: true,
        log_input: false,
        pairing_key_file: None,
        device: None,
        approvals: None,
        instance_name: "serve-loop".to_owned(),
        platform: "macos".to_owned(),
    }
}

/// Records what the engine injected instead of posting CGEvents.
#[derive(Debug, Clone, Default)]
struct Recorder {
    events: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    fn events(&self) -> Vec<String> {
        self.events
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
    }
}

impl InputSource for Recorder {
    fn open(&self, width: u32, height: u32) -> Box<dyn InputSink> {
        Box::new(RecorderSink {
            width,
            height,
            events: Arc::clone(&self.events),
        })
    }
}

struct RecorderSink {
    width: u32,
    height: u32,
    events: Arc<Mutex<Vec<String>>>,
}

impl RecorderSink {
    fn record(&self, event: String) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

impl InputSink for RecorderSink {
    fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        assert!(x <= self.width as u16 && y <= self.height as u16);
        self.record(format!("pointer {buttons} {x} {y}"));
    }

    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, scroll_x: i16, scroll_y: i16) {
        self.record(format!(
            "relative {buttons} {dx} {dy} {scroll_x} {scroll_y}"
        ));
    }

    fn scroll(&mut self, scroll_x: i16, scroll_y: i16) {
        self.record(format!("scroll {scroll_x} {scroll_y}"));
    }

    fn key(&mut self, down: bool, keysym: u32) {
        self.record(format!("key {down} {keysym:#x}"));
    }

    fn release_all(&mut self) {
        self.record("release_all".to_owned());
    }
}

/// One ordered packet off the wire.
struct Packet {
    kind: u8,
    payload: Vec<u8>,
}

async fn read_packet(stream: &mut TcpStream) -> std::io::Result<Packet> {
    let mut header = [0u8; HEADER_SIZE];
    stream.read_exact(&mut header).await?;
    let header = decode_header(&header).expect("valid OYN1 header");
    let length = header.payload_len_usize().expect("payload length");
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await?;
    Ok(Packet {
        kind: header.raw_type,
        payload,
    })
}

async fn next_packet(stream: &mut TcpStream) -> Packet {
    tokio::time::timeout(Duration::from_secs(5), read_packet(stream))
        .await
        .expect("the host sent a packet in time")
        .expect("the host sent a packet")
}

fn hello() -> Vec<u8> {
    let hello = Hello {
        version: 1,
        codec: 1,
        flags: 0,
        width: 640,
        height: 360,
        fps: 30,
        bitrate_kbps: 4_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    hello.packet()
}

/// Starts the engine and returns its port, the recorder, and a shutdown handle.
async fn start_engine(view_only: bool) -> (u16, Recorder, watch::Sender<bool>) {
    let port = free_port();
    let recorder = Recorder::default();
    let backends = mac_backends(
        Arc::new(MockDisplaySource::from_frames(
            clip(),
            WireCodec::H264,
            1280,
            720,
            60,
        )),
        Arc::new(recorder.clone()),
        PromptSwitches::default(),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = config(port, view_only);
    tokio::spawn(async move {
        run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("the engine stops without an error");
    });
    // The listener binds asynchronously; wait for it instead of racing it.
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (port, recorder, shutdown_tx)
}

async fn connect(port: u16) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to the host");
    stream.set_nodelay(true).expect("nodelay");
    stream.write_all(&hello()).await.expect("send hello");
    stream
}

#[tokio::test]
async fn a_plain_oyn1_viewer_receives_video_and_can_control() {
    let (port, recorder, shutdown) = start_engine(false).await;
    let mut stream = connect(port).await;

    let ack = next_packet(&mut stream).await;
    assert_eq!(ack.kind, TYPE_ACK);
    let ack = HelloAck::decode(&ack.payload).expect("hello ack");
    assert_eq!(ack.status, 0, "the host accepted the session");
    assert_eq!(ack.codec, 1, "H.264 is the mock stream's codec");
    assert_eq!((ack.width, ack.height), (640, 360), "requested stream size");
    assert_eq!(ack.fps, 30);
    assert_eq!(ack.transport, 0, "a TCP-video session has no UDP sender");
    assert_eq!((ack.point_width, ack.point_height), (1280.0, 720.0));

    let capabilities = next_packet(&mut stream).await;
    assert_eq!(capabilities.kind, TYPE_CAPABILITIES);
    let json = std::str::from_utf8(&capabilities.payload).expect("capabilities JSON is UTF-8");
    // The document the engine sends is frozen; this pins the keys a viewer
    // reads and that this build offers no audio.
    assert!(json.contains("\"audio\":false"), "{json}");
    assert!(json.contains("\"audioCodecs\":[]"), "{json}");
    assert!(json.contains("\"clipboard\":true"), "{json}");
    assert!(json.contains("\"width\":1280"), "{json}");
    assert!(json.contains("\"height\":720"), "{json}");
    assert!(json.contains("\"heartbeat\":true"), "{json}");

    // Collect video packets until the clip's three access units have cycled,
    // and check the first one byte for byte against the keyframe we fed in.
    let mut videos: Vec<(bool, Vec<u8>, u64)> = Vec::new();
    while videos.len() < 5 {
        let packet = next_packet(&mut stream).await;
        if packet.kind != TYPE_VIDEO {
            continue;
        }
        let frame = VideoFrame::decode(&packet.payload).expect("video payload");
        videos.push((
            frame.header.keyframe,
            frame.data.to_vec(),
            frame.header.pts_us,
        ));
    }
    let expected = clip();
    let (keyframe, data, _) = &videos[0];
    assert!(*keyframe, "the first video packet is a keyframe");
    assert_eq!(
        data, &expected[0].data,
        "the engine forwarded the clip's Annex-B bytes unchanged"
    );
    assert!(data.starts_with(&[0, 0, 0, 1]), "Annex-B start code");
    // The clip is key, delta, delta and loops, so the fourth packet is the
    // keyframe again: the host forwards the encoder's flags, it does not make
    // up its own.
    let pattern: Vec<bool> = videos.iter().map(|(keyframe, _, _)| *keyframe).collect();
    assert_eq!(pattern, [true, false, false, true, false]);
    // PTS is monotonic inside one cycle of the clip.
    assert!(videos[1].2 > videos[0].2);

    // Ping/pong carries the client's own timestamp back.
    let sent = 0x0102_0304_0506_0708u64;
    stream.write_all(&ping_packet(sent)).await.expect("ping");
    let pong = next_packet(&mut stream).await;
    assert_eq!(pong.kind, TYPE_PONG);
    assert_eq!(
        u64::from_be_bytes(pong.payload[0..8].try_into().expect("client timestamp")),
        sent,
        "the pong echoes the client's timestamp"
    );

    // Input reaches the backend, with the viewer's pixel coordinates.
    stream
        .write_all(&mouse_packet(10, 20, 0, 0, 0, 0))
        .await
        .expect("mouse");
    stream
        .write_all(&key_packet(true, u32::from(b'a')))
        .await
        .expect("key");
    stream
        .write_all(&key_packet(false, u32::from(b'a')))
        .await
        .expect("key up");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let events = recorder.events();
        if events
            .iter()
            .any(|event| event.starts_with("pointer 0 10 20"))
            && events.iter().any(|event| event == "key true 0x61")
            && events.iter().any(|event| event == "key false 0x61")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "input never reached the backend: {events:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    drop(stream);
    shutdown.send(true).expect("shutdown");
    // The engine returns once the listener notices the shutdown.
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_view_only_session_ignores_pointer_and_keys() {
    let (port, recorder, shutdown) = start_engine(true).await;
    let mut stream = connect(port).await;
    let ack = next_packet(&mut stream).await;
    assert_eq!(ack.kind, TYPE_ACK);
    assert_eq!(HelloAck::decode(&ack.payload).expect("ack").status, 0);

    // Let the session settle, then send input that must be dropped.
    let _capabilities = next_packet(&mut stream).await;
    stream
        .write_all(&mouse_packet(300, 200, 0, 0, 0, 0))
        .await
        .expect("mouse");
    stream
        .write_all(&key_packet(true, u32::from(b'z')))
        .await
        .expect("key");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let events = recorder.events();
    assert!(
        !events.iter().any(|event| event.starts_with("pointer")),
        "--view-only must not inject pointer input: {events:?}"
    );
    assert!(
        !events.iter().any(|event| event.starts_with("key true")),
        "--view-only must not inject keys: {events:?}"
    );

    drop(stream);
    shutdown.send(true).expect("shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
}
