//! Device TLS through the real acceptor, with no display and no Keychain.
//!
//! The Swift host and the Rust host share one identity directory, so the thing
//! that has to be true is: a device that paired once is served on later
//! connections *without* pairing again, from what is on disk. This test proves
//! that with two identities in temporary directories and the `wrapping.key`
//! file store the Swift host also writes:
//!
//! 1. the viewer pairs through `oyna_device::pair_with` against the running
//!    engine's acceptor;
//! 2. it reconnects with `connect_session` and gets an OYN1 ack and video over
//!    TLS;
//! 3. the host is stopped and started again from the same directory, and the
//!    viewer is still served;
//! 4. revoking the viewer on the host stops the next session.

#![cfg(target_os = "macos")]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use oyna_device::{HostAcceptor, connect_session, pair_with};
use oyna_host_engine::{EngineConfig, InputSink, InputSource};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::backend::mac_backends;
use oyna_host_macos::keystore::{self, KeyStoreChoice};
use oyna_host_macos::mock::{ClipFrame, MockDisplaySource};
use oyna_host_macos::prompter::{CliPrompter, PromptSwitches};
use oyna_protocol::{HEADER_SIZE, Hello, HelloAck, TYPE_ACK, decode_header};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

/// An input backend that records instead of posting CGEvents.
#[derive(Debug, Default)]
struct SilentInput;

impl InputSource for SilentInput {
    fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
        Box::new(SilentSink)
    }
}

struct SilentSink;

impl InputSink for SilentSink {
    fn pointer(&mut self, _buttons: u8, _x: u16, _y: u16) {}
    fn relative_pointer(&mut self, _: u8, _: i16, _: i16, _: i16, _: i16) {}
    fn scroll(&mut self, _: i16, _: i16) {}
    fn key(&mut self, _down: bool, _keysym: u32) {}
    fn release_all(&mut self) {}
}

fn clip() -> Vec<ClipFrame> {
    vec![
        ClipFrame {
            keyframe: true,
            data: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A],
        },
    ]
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
    listener.local_addr().expect("local addr").port()
}

/// A host identity directory sealed with `wrapping.key`, like an SSH host.
fn host_keystore(dir: &Path) -> Arc<HostAcceptor> {
    let (runtime, source) = keystore::open_runtime(dir, "Mac mini test host", KeyStoreChoice::File)
        .expect("host identity");
    assert_eq!(source, keystore::KeySource::File);
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::new(runtime),
        None,
        Arc::new(CliPrompter::new(PromptSwitches {
            accept_pairing: true,
            pair_typed: false,
            accept_one_off: false,
        })),
    ));
    acceptor.open_pairing_offer();
    acceptor
}

fn config(port: u16, acceptor: Arc<HostAcceptor>) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 60,
        bitrate_kbps: 8_000,
        monitor: 0,
        max_viewers: 2,
        require_consent: false,
        view_only: true,
        headless: false,
        opus: false,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: true,
        log_input: false,
        pairing_key_file: None,
        device: Some(acceptor),
        approvals: None,
        instance_name: "Mac mini test host".to_owned(),
        platform: "macos".to_owned(),
    }
}

/// Starts the engine and waits for its listener.
async fn start_host(port: u16, acceptor: Arc<HostAcceptor>) -> watch::Sender<bool> {
    let backends = mac_backends(
        Arc::new(MockDisplaySource::from_frames(
            clip(),
            WireCodec::H264,
            640,
            360,
            30,
        )),
        Arc::new(SilentInput),
        PromptSwitches::default(),
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = config(port, acceptor);
    let ready_port = port;
    tokio::spawn(async move {
        oyna_host_engine::run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("engine stops cleanly");
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", ready_port)).await.is_ok() {
            return shutdown_tx;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the host never started listening");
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

/// Reads one OYN1 packet off a stream that may be TLS or plain TCP.
async fn read_packet<S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_SIZE];
    stream.read_exact(&mut header).await?;
    let header = decode_header(&header).expect("valid OYN1 header");
    let length = header.payload_len_usize().expect("payload length");
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await?;
    Ok((header.raw_type, payload))
}

#[tokio::test]
async fn a_plaintext_hello_is_refused() {
    // Plan 13 SEC2's gate: a host with a device identity must never answer a
    // plain OYN1 hello. The TLS server sees it as a malformed handshake and
    // closes; what matters is that no OYN1 ack comes back.
    let host_dir = tempfile::tempdir().expect("host dir");
    let acceptor = host_keystore(host_dir.path());
    let port = free_port();
    let shutdown = start_host(port, acceptor).await;

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream.write_all(&hello()).await.expect("plain hello");

    let mut header = [0u8; HEADER_SIZE];
    let outcome =
        tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut header)).await;
    if let Ok(Ok(read)) = outcome {
        assert_eq!(read, HEADER_SIZE);
        assert!(
            decode_header(&header).is_err(),
            "a plaintext client received an OYN1 header: {header:?}"
        );
    }
    // A closed connection or a TLS alert are both a refusal; only an
    // authenticated session could produce a header, and none was authenticated.

    shutdown.send(true).expect("stop");
    tokio::time::sleep(Duration::from_millis(150)).await;
}

#[tokio::test]
async fn a_paired_device_is_served_without_pairing_again() {
    let host_dir = tempfile::tempdir().expect("host dir");
    let viewer_dir = tempfile::tempdir().expect("viewer dir");
    let acceptor = host_keystore(host_dir.path());
    let host_identity = acceptor.runtime().identity().device_id();

    let (viewer_runtime, _) = keystore::open_runtime(
        viewer_dir.path(),
        "Windows test viewer",
        KeyStoreChoice::File,
    )
    .expect("viewer identity");
    let viewer = Arc::new(viewer_runtime);
    let viewer_prompt = CliPrompter::new(PromptSwitches {
        accept_pairing: true,
        pair_typed: false,
        accept_one_off: false,
    });

    let port = free_port();
    let mut shutdown = start_host(port, Arc::clone(&acceptor)).await;

    // 1. Pair over the running host's acceptor.
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect for pairing");
    let paired = tokio::time::timeout(
        Duration::from_secs(20),
        pair_with(stream, &viewer, &viewer_prompt),
    )
    .await
    .expect("pairing does not hang")
    .expect("pairing succeeds");
    assert_eq!(paired.name, "Mac mini test host");
    assert_eq!(
        paired.public_key,
        acceptor.runtime().identity().public_key()
    );
    assert_eq!(paired.device_id, host_identity);

    // The host answers the comparison and then writes the peer, so the client
    // can return before the store lands (seen as a 2-in-60 flake). Wait for it
    // instead of assuming the order; the assertion is unchanged.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let trusted = keystore::list_devices(acceptor.runtime()).expect("host trust store");
        if trusted
            .iter()
            .any(|device| device.name == "Windows test viewer")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the host stored the viewer: {trusted:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // 2. Reconnect as a trusted device: TLS, hello, ack, video.
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect with the device identity");
    let (mut tls, secrets) =
        tokio::time::timeout(Duration::from_secs(20), connect_session(stream, &viewer))
            .await
            .expect("session does not hang")
            .expect("the trusted device is authenticated");
    assert_eq!(secrets.host_key, acceptor.runtime().identity().public_key());
    tls.write_all(&hello()).await.expect("hello over TLS");
    let (kind, payload) = tokio::time::timeout(Duration::from_secs(10), read_packet(&mut tls))
        .await
        .expect("the host answers")
        .expect("ack packet");
    assert_eq!(kind, TYPE_ACK);
    let ack = HelloAck::decode(&payload).expect("ack payload");
    assert_eq!(ack.status, 0);
    assert_eq!((ack.width, ack.height), (640, 360));
    drop(tls);

    // 3. Stop the host, start it again from the same directory, and connect
    //    with the same viewer identity: no pairing offer this time.
    shutdown.send(true).expect("stop the first host");
    tokio::time::sleep(Duration::from_millis(150)).await;
    let (restarted_runtime, _) =
        keystore::open_runtime(host_dir.path(), "Mac mini test host", KeyStoreChoice::File)
            .expect("host identity reopens from disk");
    assert_eq!(
        restarted_runtime.identity().device_id(),
        host_identity,
        "the identity is the sealed file, not a new key"
    );
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::new(restarted_runtime),
        None,
        Arc::new(CliPrompter::default()),
    ));
    // No offer is opened: an already-paired device must not need one.
    let port = free_port();
    shutdown = start_host(port, Arc::clone(&acceptor)).await;
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect to the restarted host");
    let (mut tls, _) =
        tokio::time::timeout(Duration::from_secs(20), connect_session(stream, &viewer))
            .await
            .expect("session does not hang")
            .expect("the stored pairing serves the viewer again");
    tls.write_all(&hello()).await.expect("hello over TLS");
    let (kind, payload) = tokio::time::timeout(Duration::from_secs(10), read_packet(&mut tls))
        .await
        .expect("the host answers")
        .expect("ack packet");
    assert_eq!(kind, TYPE_ACK);
    assert_eq!(HelloAck::decode(&payload).expect("ack").status, 0);
    drop(tls);

    // 4. Revoke on the host; the next session is refused.
    keystore::revoke_device(acceptor.runtime(), "Windows test viewer").expect("revoke");
    assert!(
        keystore::list_devices(acceptor.runtime())
            .expect("trust store")
            .is_empty(),
        "the revoked device leaves the group"
    );
    let refused = async {
        let stream = TcpStream::connect(("127.0.0.1", port)).await?;
        let (mut tls, _) = connect_session(stream, &viewer)
            .await
            .map_err(std::io::Error::other)?;
        tls.write_all(&hello()).await?;
        let _ = read_packet(&mut tls).await?;
        Ok::<(), std::io::Error>(())
    };
    let outcome = tokio::time::timeout(Duration::from_secs(20), refused).await;
    // A TLS 1.3 server may complete the handshake before it checks the client
    // certificate, and then the session simply ends with no ack packet; either
    // way the viewer must not come away with a session.
    let refused_cleanly = matches!(outcome, Ok(Err(_)));
    assert!(
        refused_cleanly,
        "a revoked device must not get a session back"
    );

    shutdown.send(true).expect("stop the restarted host");
    tokio::time::sleep(Duration::from_millis(100)).await;
}
