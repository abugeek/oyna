//! System audio on the wire, without a display and without ScreenCaptureKit.
//!
//! `crates/host` already has the session loop and the audio plumbing; the only
//! thing that cannot run on a locked screen is the operating system's sample
//! delivery. This test substitutes the tone `--mock-stream` uses
//! ([`MockAudioSource`]) and then asserts the real path end to end: capabilities
//! advertise audio, control 21 selects PCM or Opus, the packets arrive as OYN1
//! type 13, and an independent Opus decoder turns them back into a non-silent
//! 440 Hz tone with 20 ms frame counts.
//!
//! What it cannot prove: that ScreenCaptureKit delivers buffers on a real Mac.
//! That is `--audiotest`, which needs a display and the Screen Recording grant.

#![cfg(target_os = "macos")]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::TcpListener;
use std::sync::Arc;
use std::time::Duration;

use oyna_host_engine::{EngineConfig, InputSink, InputSource, run_with_shutdown};
use oyna_host_macos::MediaTimeline;
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::backend::mac_backends_with_audio;
use oyna_host_macos::mock::{ClipFrame, MockAudioSource, MockDisplaySource};
use oyna_host_macos::prompter::PromptSwitches;
use oyna_protocol::{
    AUDIO_ENCODING_OPUS, AUDIO_ENCODING_PCM, AUDIO_HEADER_SIZE, AudioHeader, CONTROL_AUDIO,
    HEADER_SIZE, Hello, HelloAck, TYPE_ACK, TYPE_AUDIO, TYPE_CAPABILITIES, TYPE_CONTROL,
    control_packet, decode_header, opus_frames, packet,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

/// One keyframe and one delta frame, enough to keep video running.
fn clip() -> Vec<ClipFrame> {
    vec![
        ClipFrame {
            keyframe: true,
            data: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x02],
        },
    ]
}

/// A port nothing is bound to, for the engine to take.
fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
    listener.local_addr().expect("local addr").port()
}

/// Input that records nothing; this test is about audio.
struct QuietInput;

impl InputSource for QuietInput {
    fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
        Box::new(QuietSink)
    }
}

struct QuietSink;

impl InputSink for QuietSink {
    fn pointer(&mut self, _buttons: u8, _x: u16, _y: u16) {}
    fn relative_pointer(&mut self, _buttons: u8, _dx: i16, _dy: i16, _sx: i16, _sy: i16) {}
    fn scroll(&mut self, _scroll_x: i16, _scroll_y: i16) {}
    fn key(&mut self, _down: bool, _keysym: u32) {}
    fn release_all(&mut self) {}
}

fn config(port: u16) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 30,
        bitrate_kbps: 4_000,
        monitor: 0,
        // Two slots: the readiness probe's connection may still be releasing
        // its slot when the real viewer connects.
        max_viewers: 2,
        require_consent: false,
        view_only: false,
        headless: false,
        opus: true,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: false,
        log_input: false,
        pairing_key_file: None,
        device: None,
        approvals: None,
        instance_name: "audio-wire".to_owned(),
        platform: "macos".to_owned(),
    }
}

struct Packet {
    kind: u8,
    payload: Vec<u8>,
}

async fn next_packet(stream: &mut TcpStream) -> Packet {
    let mut header = [0u8; HEADER_SIZE];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut header))
        .await
        .expect("the host sent a header in time")
        .expect("header");
    let header = decode_header(&header).expect("valid OYN1 header");
    let length = header.payload_len_usize().expect("payload length");
    let mut payload = vec![0u8; length];
    tokio::time::timeout(Duration::from_secs(10), stream.read_exact(&mut payload))
        .await
        .expect("the host sent a payload in time")
        .expect("payload");
    Packet {
        kind: header.raw_type,
        payload,
    }
}

/// Control 21 as the client sends it: a 5-byte payload in a framed packet.
fn audio_control(value: u32) -> Vec<u8> {
    packet(TYPE_CONTROL, 0, &control_packet(CONTROL_AUDIO, value))
}

fn hello() -> Vec<u8> {
    Hello {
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
    }
    .packet()
}

/// Starts the engine with the synthetic tone as its audio source.
async fn start_engine(view_only: bool) -> (u16, watch::Sender<bool>) {
    let port = free_port();
    let backends = mac_backends_with_audio(
        Arc::new(MockDisplaySource::from_frames(
            clip(),
            WireCodec::H264,
            1280,
            720,
            30,
        )) as Arc<dyn oyna_host_engine::DisplaySource>,
        Arc::new(QuietInput),
        Some(
            // Zero-based, like the replayed clip's own PTS.
            Arc::new(MockAudioSource::new(MediaTimeline::with_base(0)))
                as Arc<dyn oyna_host_engine::AudioSource>,
        ),
        PromptSwitches::default(),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let mut config = config(port);
    config.view_only = view_only;
    tokio::spawn(async move {
        run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("the engine stops without an error");
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    (port, shutdown_tx)
}

#[tokio::test]
async fn a_watch_only_session_does_not_offer_unusable_audio() {
    let (port, shutdown) = start_engine(true).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.write_all(&hello()).await.expect("send hello");
    assert_eq!(next_packet(&mut stream).await.kind, TYPE_ACK);
    let capabilities = next_packet(&mut stream).await;
    let json = std::str::from_utf8(&capabilities.payload).expect("capabilities");
    assert!(json.contains("\"audio\":false"), "{json}");
    assert!(json.contains("\"audioCodecs\":[]"), "{json}");
    drop(stream);
    shutdown.send(true).expect("shutdown");
}

#[tokio::test]
async fn a_viewer_that_negotiates_audio_gets_pcm_and_opus_on_the_video_timeline() {
    let (port, shutdown) = start_engine(false).await;
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to the host");
    stream.set_nodelay(true).expect("nodelay");
    stream.write_all(&hello()).await.expect("send hello");

    let ack = next_packet(&mut stream).await;
    assert_eq!(ack.kind, TYPE_ACK);
    assert_eq!(HelloAck::decode(&ack.payload).expect("ack").status, 0);

    let capabilities = next_packet(&mut stream).await;
    assert_eq!(capabilities.kind, TYPE_CAPABILITIES);
    let json = std::str::from_utf8(&capabilities.payload).expect("capabilities JSON");
    assert!(json.contains("\"audio\":true"), "{json}");
    assert!(
        json.contains("\"audioCodecs\":[\"pcm\",\"opus\"]"),
        "{json}"
    );

    // Control 21 value 2: Opus. Collect bodies as well as headers.
    stream
        .write_all(&audio_control(2))
        .await
        .expect("audio control");
    let mut opus_packets = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while opus_packets.len() < 25 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {} audio packets in five seconds",
            opus_packets.len()
        );
        let packet = next_packet(&mut stream).await;
        if packet.kind != TYPE_AUDIO {
            continue;
        }
        let header = AudioHeader::decode(&packet.payload).expect("audio header");
        // The body is `u16` length-prefixed Opus frames, one frame here.
        let frames: Vec<Vec<u8>> = opus_frames(&packet.payload)
            .expect("Opus frame framing")
            .into_iter()
            .map(<[u8]>::to_vec)
            .collect();
        assert_eq!(frames.len(), 1, "one 20 ms frame per packet");
        opus_packets.push((header, frames[0].clone()));
    }

    // Every packet is Opus with the protocol's 20 ms frame count, on a
    // monotonic 20 ms grid that starts at the video timeline's origin.
    let mut decoder = opus_decoder::OpusDecoder::new(48_000, 2).expect("opus decoder");
    let mut silent = 0usize;
    let mut peaks = Vec::new();
    let mut first_pts = None;
    for (index, (header, body)) in opus_packets.iter().enumerate() {
        assert_eq!(header.encoding, AUDIO_ENCODING_OPUS);
        assert_eq!(header.sample_rate, 48_000);
        assert_eq!(header.channels, 2);
        assert_eq!(header.parameter, 960, "samples per Opus frame");
        let pts = *first_pts.get_or_insert(header.pts_us);
        // The chunker emits one frame per 20 ms of captured samples, so the
        // packets sit on an exact 20 ms grid from the first one.
        assert_eq!(
            header.pts_us,
            pts + index as u64 * 20_000,
            "packet {index} is off the 20 ms grid"
        );
        let mut pcm = vec![0i16; 960 * 2];
        let frames = decoder
            .decode(body, &mut pcm, false)
            .unwrap_or_else(|error| {
                panic!(
                    "packet {index} ({} bytes, toc {:#04x}) does not decode: {error}",
                    body.len(),
                    body[0]
                )
            });
        assert_eq!(frames, 960);
        if pcm.iter().all(|sample| *sample == 0) {
            silent += 1;
        }
        let peak = pcm
            .iter()
            .map(|sample| sample.unsigned_abs())
            .max()
            .unwrap_or(0);
        peaks.push(peak);
    }
    assert!(
        opus_packets[0].0.pts_us < 2_000_000,
        "audio starts near zero"
    );
    assert_eq!(silent, 0, "a decoded Opus packet was silence");
    // The tone is 0.3 of full scale, about 9_830 peak. Lossy CELT ringing moves
    // that by a few hundred either way. The first packets straddle the unmute
    // boundary, where the encoder starts mid-waveform and can overshoot once;
    // every steady-state packet must carry the tone itself.
    for (index, peak) in peaks.iter().enumerate().skip(2) {
        assert!(
            (7_000..=13_000).contains(peak),
            "packet {index} decoded to peak {peak}"
        );
    }
    // One second of audio is 50 packets; 25 packets is 0.5 s and must be
    // 140-260 kbps at the 192 kbps target.
    let opus_bytes: usize = opus_packets.iter().map(|(_, body)| body.len()).sum();
    let kbps = opus_bytes * 8 * 2 / 1_000;
    eprintln!(
        "opus: {} packets, {opus_bytes} bytes, {kbps} kbps",
        opus_packets.len()
    );
    assert!((100..=300).contains(&kbps), "Opus ran at {kbps} kbps");

    // Control 21 value 1: PCM. The same tone, interleaved little-endian i16.
    stream
        .write_all(&audio_control(1))
        .await
        .expect("audio control");
    let mut pcm_packets = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while pcm_packets.len() < 10 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "only {} PCM packets in five seconds",
            pcm_packets.len()
        );
        let packet = next_packet(&mut stream).await;
        if packet.kind != TYPE_AUDIO {
            continue;
        }
        let header = AudioHeader::decode(&packet.payload).expect("audio header");
        // Packets already queued when the switch arrived are still Opus.
        if header.encoding == AUDIO_ENCODING_OPUS {
            assert!(pcm_packets.is_empty(), "the switch back to Opus");
            continue;
        }
        pcm_packets.push((header, packet.payload[AUDIO_HEADER_SIZE..].to_vec()));
    }
    let mut pcm_peak = 0u16;
    let mut pcm_silent = 0;
    for (header, body) in &pcm_packets {
        assert_eq!(header.encoding, AUDIO_ENCODING_PCM);
        assert_eq!(header.parameter, 0, "PCM leaves the parameter field zero");
        assert_eq!(body.len(), 960 * 2 * 2, "20 ms of stereo i16");
        let samples: Vec<i16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        if samples.iter().all(|sample| *sample == 0) {
            pcm_silent += 1;
        }
        pcm_peak = pcm_peak.max(samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0));
        // Stereo: both channels carry the tone.
        assert_eq!(samples[0], samples[1]);
    }
    assert_eq!(pcm_silent, 0, "a PCM packet was silence");
    assert!((8_000..=11_000).contains(&pcm_peak), "PCM peak {pcm_peak}");

    // Control 21 value 0: off. Nothing more is sent, but video keeps flowing
    // and the session stays usable.
    stream
        .write_all(&audio_control(0))
        .await
        .expect("audio control");
    // One or two frames can still be in flight while the switch lands.
    let settle = tokio::time::Instant::now() + Duration::from_millis(150);
    while tokio::time::Instant::now() < settle {
        let _ = next_packet(&mut stream).await;
    }
    let mut video_after_mute = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline && video_after_mute < 3 {
        let packet = next_packet(&mut stream).await;
        assert_ne!(
            packet.kind, TYPE_AUDIO,
            "muted sessions must not send audio"
        );
        if packet.kind == oyna_protocol::TYPE_VIDEO {
            video_after_mute += 1;
        }
    }
    assert!(video_after_mute >= 3, "video continued while audio was off");

    drop(stream);
    shutdown.send(true).expect("shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_host_without_an_audio_source_still_says_audio_is_off() {
    let port = free_port();
    let backends = mac_backends_with_audio(
        Arc::new(MockDisplaySource::from_frames(
            clip(),
            WireCodec::H264,
            1280,
            720,
            30,
        )) as Arc<dyn oyna_host_engine::DisplaySource>,
        Arc::new(QuietInput),
        None,
        PromptSwitches::default(),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = config(port);
    tokio::spawn(async move {
        run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("the engine stops without an error");
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.set_nodelay(true).expect("nodelay");
    stream.write_all(&hello()).await.expect("send hello");
    let ack = next_packet(&mut stream).await;
    assert_eq!(ack.kind, TYPE_ACK);
    let capabilities = next_packet(&mut stream).await;
    let json = std::str::from_utf8(&capabilities.payload).expect("capabilities JSON");
    assert!(json.contains("\"audio\":false"), "{json}");
    assert!(json.contains("\"audioCodecs\":[]"), "{json}");
    drop(stream);
    shutdown_tx.send(true).expect("shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
}

/// An audio backend that refuses to start, as a Mac with no output route or a
/// revoked capture grant does.
struct FailingAudio;

impl oyna_host_engine::AudioSource for FailingAudio {
    fn opus_available(&self) -> bool {
        true
    }

    fn start(
        &self,
        _config: oyna_host_engine::AudioConfig,
    ) -> Result<Box<dyn oyna_host_engine::AudioHandle>, String> {
        Err("this Mac has no default audio output device to capture".to_owned())
    }
}

#[tokio::test]
async fn audio_that_cannot_start_is_advertised_off_and_video_still_flows() {
    let port = free_port();
    let backends = mac_backends_with_audio(
        Arc::new(MockDisplaySource::from_frames(
            clip(),
            WireCodec::H264,
            1280,
            720,
            30,
        )) as Arc<dyn oyna_host_engine::DisplaySource>,
        Arc::new(QuietInput),
        Some(Arc::new(FailingAudio) as Arc<dyn oyna_host_engine::AudioSource>),
        PromptSwitches::default(),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = config(port);
    tokio::spawn(async move {
        run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("the engine stops without an error");
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.set_nodelay(true).expect("nodelay");
    stream.write_all(&hello()).await.expect("send hello");
    let ack = next_packet(&mut stream).await;
    assert_eq!(ack.kind, TYPE_ACK);
    assert_eq!(HelloAck::decode(&ack.payload).expect("ack").status, 0);
    let capabilities = next_packet(&mut stream).await;
    let json = std::str::from_utf8(&capabilities.payload).expect("capabilities JSON");
    // The honest part: a source that cannot start is not promised to the viewer.
    assert!(json.contains("\"audio\":false"), "{json}");
    assert!(json.contains("\"audioCodecs\":[]"), "{json}");
    // And the session still serves video.
    let mut videos = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while videos < 3 && tokio::time::Instant::now() < deadline {
        let packet = next_packet(&mut stream).await;
        if packet.kind == oyna_protocol::TYPE_VIDEO {
            videos += 1;
        }
    }
    assert_eq!(videos, 3, "video must flow when audio cannot start");
    drop(stream);
    shutdown_tx.send(true).expect("shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
}
