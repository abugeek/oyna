//! Plan 14 PR2: the advertising key reaches only a device that trusts the
//! host, and the viewer can resolve the host's daily `rid` from it.
//!
//! The Mac host always advertises a neutral label; the name behind it lives in
//! the sealed advertising key. That key may only travel inside a mutually
//! authenticated session (OYN1 type 29 `ADV_KEY`, capability `advKey`), so this
//! test drives the real engine twice: once as a paired device (the key must
//! arrive and persist) and once as a one-off visitor (it must not).

#![cfg(target_os = "macos")]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use oyna_device::{HostAcceptor, connect_once, connect_session, pair_with};
use oyna_host_engine::{EngineConfig, InputSink, InputSource};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::backend::mac_backends;
use oyna_host_macos::keystore::{self, KeyStoreChoice};
use oyna_host_macos::mock::{ClipFrame, MockDisplaySource};
use oyna_host_macos::prompter::{CliPrompter, PromptSwitches};
use oyna_protocol::{HEADER_SIZE, Hello, PacketType, decode_adv_key, decode_header};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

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
    vec![ClipFrame {
        keyframe: true,
        data: vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE],
    }]
}

fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
    listener.local_addr().expect("local addr").port()
}

fn host_acceptor(dir: &Path, accept_one_off: bool) -> Arc<HostAcceptor> {
    let (runtime, _) = keystore::open_runtime(dir, "Mac mini test host", KeyStoreChoice::File)
        .expect("host identity");
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::new(runtime),
        None,
        Arc::new(CliPrompter::new(PromptSwitches {
            accept_pairing: true,
            pair_typed: false,
            accept_one_off,
        })),
    ));
    acceptor.open_pairing_offer();
    acceptor
}

fn config(port: u16, acceptor: Arc<HostAcceptor>) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 30,
        bitrate_kbps: 4_000,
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
        // The engine's own prompter answers the one-off consent prompt; the
        // acceptor's switches only answer pairing.
        PromptSwitches {
            accept_pairing: true,
            pair_typed: false,
            accept_one_off: true,
        },
    );
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let config = config(port, acceptor);
    tokio::spawn(async move {
        oyna_host_engine::run_with_shutdown(config, backends, shutdown_rx)
            .await
            .expect("engine stops cleanly");
    });
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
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

async fn read_packet<S: AsyncRead + Unpin>(stream: &mut S) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_SIZE];
    stream.read_exact(&mut header).await?;
    let header = decode_header(&header).expect("valid OYN1 header");
    let length = header.payload_len_usize().expect("payload length");
    let mut payload = vec![0u8; length];
    stream.read_exact(&mut payload).await?;
    Ok((header.raw_type, payload))
}

/// Reads until the capabilities document arrives, returning the packet type
/// sequence and the advertising key if one was sent.
async fn read_until_capabilities<S: AsyncRead + Unpin>(
    stream: &mut S,
) -> (Vec<u8>, Option<[u8; 32]>, Vec<u8>) {
    let mut kinds = Vec::new();
    let mut advertising_key = None;
    loop {
        let (kind, payload) = tokio::time::timeout(Duration::from_secs(10), read_packet(stream))
            .await
            .expect("the host answers")
            .expect("packet");
        kinds.push(kind);
        if kind == PacketType::AdvKey.wire_id() {
            advertising_key = Some(decode_adv_key(&payload).expect("32-byte key"));
        }
        if kind == PacketType::Capabilities.wire_id() {
            return (kinds, advertising_key, payload);
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test]
async fn a_trusted_device_receives_and_persists_the_advertising_key() {
    let host_dir = tempfile::tempdir().expect("host dir");
    let viewer_dir = tempfile::tempdir().expect("viewer dir");
    let acceptor = host_acceptor(host_dir.path(), false);
    let mut host_key = [0u8; 32];
    host_key.copy_from_slice(acceptor.runtime().identity().public_key());
    let expected = *acceptor.runtime().advertising_key().as_bytes();

    let (viewer_runtime, _) =
        keystore::open_runtime(viewer_dir.path(), "Test viewer", KeyStoreChoice::File)
            .expect("viewer identity");
    let viewer = Arc::new(viewer_runtime);
    let viewer_prompt = CliPrompter::new(PromptSwitches {
        accept_pairing: true,
        pair_typed: false,
        accept_one_off: false,
    });

    let port = free_port();
    let shutdown = start_host(port, Arc::clone(&acceptor)).await;

    // Pair, so the next connection is a mutually authenticated device session.
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect for pairing");
    tokio::time::timeout(
        Duration::from_secs(20),
        pair_with(stream, &viewer, &viewer_prompt),
    )
    .await
    .expect("pairing does not hang")
    .expect("pairing succeeds");

    // A trusted session receives the key after the trust records, before the
    // capabilities that announce it.
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect as a trusted device");
    let (mut tls, secrets) =
        tokio::time::timeout(Duration::from_secs(20), connect_session(stream, &viewer))
            .await
            .expect("session does not hang")
            .expect("trusted device authenticated");
    assert_eq!(secrets.host_key, host_key);
    tls.write_all(&hello()).await.expect("hello over TLS");
    let (kinds, advertising_key, capabilities) = read_until_capabilities(&mut tls).await;

    let capability_text = String::from_utf8_lossy(&capabilities);
    assert!(
        capability_text.contains("\"advKey\":{\"version\":1}"),
        "a trusted session learns the capability: {capability_text}"
    );
    let key = advertising_key.expect("a trusted session receives the key");
    assert_eq!(key, expected, "the host's sealed advertising key");
    let key_at = kinds
        .iter()
        .position(|kind| *kind == PacketType::AdvKey.wire_id())
        .expect("type 29 in the stream");
    let capabilities_at = kinds
        .iter()
        .position(|kind| *kind == PacketType::Capabilities.wire_id())
        .expect("capabilities in the stream");
    assert!(
        key_at < capabilities_at,
        "the key precedes the capabilities"
    );
    // The key never appears in an unencrypted packet body of another type.
    assert!(
        !contains(&capabilities, &key),
        "the capability document must not carry the key itself"
    );
    drop(tls);

    // The viewer stores it with the trusted host and can resolve the host's
    // daily rid afterwards, even after reopening the store from disk.
    assert!(
        viewer
            .store_advertising_key(&host_key, key)
            .expect("store the key"),
        "a trusted host takes the key"
    );
    let reopened = keystore::open_runtime(viewer_dir.path(), "Test viewer", KeyStoreChoice::File)
        .expect("reopen the viewer")
        .0;
    let now = SystemTime::now();
    let stored = reopened
        .advertising_key_for(&host_key)
        .expect("the key persisted");
    assert_eq!(stored, key);
    let today = oyna_core::AdvertisingKey::from_bytes(stored).today(now);
    assert_eq!(
        reopened
            .device_for_rid(&today.bytes, now)
            .map(|device| device.public_key),
        Some(host_key),
        "the host's name is behind today's rid"
    );

    shutdown.send(true).expect("stop the host");
    tokio::time::sleep(Duration::from_millis(100)).await;
}

#[tokio::test]
async fn a_one_off_session_never_receives_the_key() {
    let host_dir = tempfile::tempdir().expect("host dir");
    let viewer_dir = tempfile::tempdir().expect("viewer dir");
    let acceptor = host_acceptor(host_dir.path(), true);

    let (viewer_runtime, _) =
        keystore::open_runtime(viewer_dir.path(), "Unknown viewer", KeyStoreChoice::File)
            .expect("viewer identity");
    let viewer = Arc::new(viewer_runtime);

    let port = free_port();
    let shutdown = start_host(port, acceptor).await;

    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect as a one-off visitor");
    let (mut tls, _) = tokio::time::timeout(Duration::from_secs(20), connect_once(stream, &viewer))
        .await
        .expect("one-off session does not hang")
        .expect("the host serves a one-off visitor");
    tls.write_all(&hello()).await.expect("hello over TLS");
    let (kinds, advertising_key, capabilities) = read_until_capabilities(&mut tls).await;

    assert!(
        !kinds.contains(&PacketType::AdvKey.wire_id()),
        "an untrusted session must not receive the advertising key: {kinds:?}"
    );
    assert!(advertising_key.is_none());
    let capability_text = String::from_utf8_lossy(&capabilities);
    assert!(
        !capability_text.contains("advKey"),
        "an untrusted session must not be told to expect the key: {capability_text}"
    );
    drop(tls);

    shutdown.send(true).expect("stop the host");
    tokio::time::sleep(Duration::from_millis(100)).await;
}
