//! File transfer to the real Mac host, over real TLS, into a temporary folder.
//!
//! This is plan 06 M4's non-hardware proof: the engine, admission, the trust
//! store's `files` permission, the OYN1 session, the sans-IO receiver and the
//! `openat`/`O_NOFOLLOW` Unix sink all run for real. Only two things are
//! replaced: the display is a clip replayer (there is no display attached to a
//! Mac under SSH) and the destination is a tempdir instead of
//! `~/Downloads/Oyna`, because a test must not write into the person's
//! download folder.
//!
//! It asserts, over the wire:
//!
//! 1. a paired device with the `files` permission sees the capability, sends a
//!    file, gets credit back, and the bytes on disk are identical (FNV-1a);
//! 2. a second transfer of the same name lands as `name (2).ext` and the first
//!    file is not touched;
//! 3. hostile names (`../../etc/passwd`, an absolute path, a 300-byte name) are
//!    refused with `badName` and nothing is created;
//! 4. a transfer interrupted by a disconnect leaves no partial and no final
//!    file;
//! 5. a device without `files` is offered no capability and its offer is
//!    refused with `noPermission`;
//! 6. a cancel from the viewer deletes the partial.

#![cfg(target_os = "macos")]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_core::Permissions;
use oyna_device::{DeviceRuntime, HostAcceptor, connect_session, pair_with};
use oyna_host_engine::{Backends, EngineConfig, InputSink, InputSource};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::backend::mac_backends;
use oyna_host_macos::files::MacFileSinks;
use oyna_host_macos::keystore::{self, KeyStoreChoice};
use oyna_host_macos::mock::{ClipFrame, MockDisplaySource};
use oyna_host_macos::prompter::{CliPrompter, PromptSwitches};
use oyna_protocol::files::{FileData, FileDone, FileOffer, FileReply, OfferedFile, ReplyStatus};
use oyna_protocol::{
    CancelReason, HEADER_SIZE, Hello, HelloAck, TYPE_ACK, TYPE_ADV_KEY, TYPE_CAPABILITIES,
    TYPE_FILE_CANCEL, TYPE_FILE_CREDIT, TYPE_FILE_DATA, TYPE_FILE_OFFER, TYPE_FILE_REPLY,
    TYPE_PONG, TYPE_RESUME_TOKEN, TYPE_TRUST, decode_header, packet, ping_packet,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

/// Both halves of a session, so a helper can hand back one object.
trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}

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

fn host_keystore(dir: &Path) -> Arc<HostAcceptor> {
    let (runtime, _source) =
        keystore::open_runtime(dir, "Mac mini test host", KeyStoreChoice::File)
            .expect("host identity");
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
        // The device's own permissions decide; `--view-only` is not set, so a
        // device with `control` and `files` may write.
        view_only: false,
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

/// Starts the engine writing into `destination` and waits for its listener.
async fn start_host(
    port: u16,
    acceptor: Arc<HostAcceptor>,
    destination: PathBuf,
) -> watch::Sender<bool> {
    let backends = Backends {
        // A tempdir, not the real ~/Downloads/Oyna.
        files: Some(Arc::new(MacFileSinks::in_directory(destination))),
        ..mac_backends(
            Arc::new(MockDisplaySource::from_frames(
                clip(),
                WireCodec::H264,
                640,
                360,
                30,
            )),
            Arc::new(SilentInput),
            PromptSwitches::default(),
        )
    };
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

/// The next packet that is not media. The mock display streams video (and the
/// session's timing samples) alongside every session; this test only cares
/// about the file packets, so those two types are skipped rather than asserted
/// on — `serve_loop.rs` pins the video bytes.
async fn next_packet<S: AsyncRead + Unpin>(stream: &mut S) -> (u8, Vec<u8>) {
    loop {
        let packet = tokio::time::timeout(Duration::from_secs(10), read_packet(stream))
            .await
            .expect("the host answers in time")
            .expect("a well-formed packet");
        if packet.0 != oyna_protocol::TYPE_VIDEO && packet.0 != oyna_protocol::TYPE_TIMING {
            return packet;
        }
    }
}

/// Reads until a pong, so every packet sent before the ping was handled.
async fn sync<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, token: u64) {
    stream.write_all(&ping_packet(token)).await.expect("ping");
    loop {
        let (kind, _) = next_packet(stream).await;
        if kind == TYPE_PONG {
            return;
        }
    }
}

fn offer(id: u32, files: &[(&str, u64)]) -> Vec<u8> {
    let total = files.iter().map(|(_, size)| size).sum();
    let payload = FileOffer {
        transfer_id: id,
        file_count: u16::try_from(files.len()).expect("fits"),
        total_bytes: total,
        files: files
            .iter()
            .map(|(name, size)| OfferedFile {
                size: *size,
                name: (*name).to_string(),
            })
            .collect(),
    }
    .encode()
    .expect("encode");
    packet(TYPE_FILE_OFFER, 0, &payload)
}

fn data(id: u32, index: u16, offset: u64, bytes: &[u8]) -> Vec<u8> {
    packet(
        TYPE_FILE_DATA,
        0,
        &FileData::encode(id, index, offset, bytes).expect("encode"),
    )
}

/// Writes a whole file while reading what the host sends, then waits for the
/// transfer's `fileDone`.
///
/// Reading *while* sending matters: the host has one writer queue, so a client
/// that stops reading stalls the host's next credit `send` behind video. A real
/// viewer's priority writer reads continuously, and so does this helper.
async fn send_file_until_done<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    id: u32,
    index: u16,
    bytes: &[u8],
) -> (Vec<u8>, FileDone) {
    let mut kinds = Vec::new();
    let mut done = None;
    for (n, chunk) in bytes.chunks(16_384).enumerate() {
        stream
            .write_all(&data(id, index, (n * 16_384) as u64, chunk))
            .await
            .expect("file data");
        while let Ok(Ok((kind, payload))) =
            tokio::time::timeout(Duration::from_millis(2), read_packet(stream)).await
        {
            match kind {
                oyna_protocol::TYPE_VIDEO | oyna_protocol::TYPE_TIMING => {}
                oyna_protocol::TYPE_FILE_DONE => {
                    done = FileDone::decode(&payload).ok();
                    kinds.push(kind);
                }
                other => kinds.push(other),
            }
        }
        if done.is_some() {
            break;
        }
    }
    while done.is_none() {
        let (kind, payload) = next_packet(stream).await;
        if kind == oyna_protocol::TYPE_FILE_DONE {
            done = FileDone::decode(&payload).ok();
        }
        kinds.push(kind);
    }
    (kinds, done.expect("a completion"))
}

/// Reads packets until the transfer's `fileDone`, returning the types seen.
async fn read_to_done<S: AsyncRead + Unpin>(stream: &mut S) -> (Vec<u8>, FileDone) {
    let mut kinds = Vec::new();
    loop {
        let (kind, payload) = next_packet(stream).await;
        if kind == oyna_protocol::TYPE_FILE_DONE {
            return (kinds, FileDone::decode(&payload).expect("done"));
        }
        kinds.push(kind);
    }
}

/// FNV-1a: a byte-for-byte comparison of an independent hash on both sides,
/// without adding a dependency for a test.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn names_in(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .expect("list the destination")
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Connects as the paired viewer, sends hello, and returns the session after
/// the ack together with the capabilities document the host sent.
///
/// The session is used sequentially (write, then read): the host answers every
/// offer before it needs anything else, so one stream object is enough.
async fn trusted_session(port: u16, viewer: &Arc<DeviceRuntime>) -> (impl Duplex + use<>, Vec<u8>) {
    let stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect with the device identity");
    let (mut tls, _secrets) =
        tokio::time::timeout(Duration::from_secs(20), connect_session(stream, viewer))
            .await
            .expect("session does not hang")
            .expect("the trusted device is authenticated");
    tls.write_all(&hello()).await.expect("hello over TLS");
    let (kind, payload) = next_packet(&mut tls).await;
    assert_eq!(kind, TYPE_ACK);
    assert_eq!(HelloAck::decode(&payload).expect("ack").status, 0);
    // A trusted session also receives signed records and the advertising key
    // (plan 14 PR2) before the capabilities document.
    let capabilities = loop {
        let (kind, payload) = next_packet(&mut tls).await;
        match kind {
            TYPE_CAPABILITIES => break payload,
            TYPE_TRUST | TYPE_ADV_KEY | TYPE_RESUME_TOKEN => {}
            other => panic!("unexpected packet {other} before the capabilities"),
        }
    };
    (tls, capabilities)
}

#[tokio::test]
async fn a_permitted_device_sends_files_that_land_byte_identical() {
    let host_dir = tempfile::tempdir().expect("host dir");
    let viewer_dir = tempfile::tempdir().expect("viewer dir");
    let downloads = tempfile::tempdir().expect("destination");
    let acceptor = host_keystore(host_dir.path());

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
    let shutdown = start_host(port, Arc::clone(&acceptor), downloads.path().to_path_buf()).await;

    // Pair: a personal device gets every permission, `files` included.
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
    // The viewer's pairing call returns before the host has necessarily
    // finished storing it, so wait for the record instead of racing it (the
    // same wait `tests/device_tls.rs` does).
    let deadline = Instant::now() + Duration::from_secs(5);
    let paired_device = loop {
        let found = keystore::list_devices(acceptor.runtime())
            .expect("trust store")
            .into_iter()
            .find(|device| device.name == "Windows test viewer");
        if let Some(device) = found {
            break device;
        }
        assert!(Instant::now() < deadline, "the viewer is trusted");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(
        paired_device.permissions.contains(Permissions::FILES),
        "a personal device is trusted with files by default"
    );
    let viewer_key = paired_device.public_key;

    // --- 1. A real transfer over TLS. -------------------------------------
    let (mut tls, capabilities) = trusted_session(port, &viewer).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("capabilities JSON");
    assert_eq!(json["files"]["version"], 1, "{json}");
    assert_eq!(json["files"]["chunk"], 16_384);
    assert_eq!(json["files"]["maxFileBytes"], 4_294_967_296u64);
    assert_eq!(json["files"]["maxTransferBytes"], 17_179_869_184u64);
    assert_eq!(json["files"]["maxFiles"], 256);
    assert_eq!(json["files"]["window"], 1_048_576);

    // 600 KB is more than half the credit window, so credit packets really
    // flow mid-transfer rather than only at the end.
    let body: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    tls.write_all(&offer(1, &[("report.pdf", body.len() as u64)]))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut tls).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    let reply = FileReply::decode(&payload).expect("reply");
    assert_eq!(reply.transfer_id, 1);
    assert_eq!(reply.status, ReplyStatus::Accepted.wire_id());
    assert_eq!(reply.credit, 1_048_576);

    let (kinds, done) = send_file_until_done(&mut tls, 1, 0, &body).await;
    assert!(
        kinds.contains(&TYPE_FILE_CREDIT),
        "600 KB returns credit mid-transfer: {kinds:?}"
    );
    assert_eq!(done.transfer_id, 1);
    assert_eq!(done.status, 0);
    assert_eq!(done.saved_count, 1);

    let path = downloads.path().join("report.pdf");
    let saved = std::fs::read(&path).expect("the file landed");
    assert_eq!(saved.len(), body.len());
    assert_eq!(fnv1a(&saved), fnv1a(&body), "byte-identical");
    assert_eq!(
        names_in(downloads.path()),
        ["report.pdf"],
        "no partial file is left behind"
    );

    // --- 2. The same name again gets a unique path. -----------------------
    tls.write_all(&offer(2, &[("report.pdf", 6)]))
        .await
        .expect("offer");
    assert_eq!(
        FileReply::decode(&next_packet(&mut tls).await.1)
            .expect("reply")
            .status,
        ReplyStatus::Accepted.wire_id()
    );
    tls.write_all(&data(2, 0, 0, b"second"))
        .await
        .expect("data");
    let (_, done) = read_to_done(&mut tls).await;
    assert_eq!(done.saved_count, 1);
    assert_eq!(std::fs::read(&path).expect("first file"), body);
    assert_eq!(
        std::fs::read(downloads.path().join("report (2).pdf")).expect("second file"),
        b"second"
    );

    // --- 3. Hostile names never create anything. --------------------------
    let long = "x".repeat(300);
    let outside = downloads
        .path()
        .parent()
        .expect("parent")
        .join("escape.txt");
    let hostile: [(u32, &str); 6] = [
        (3, "../../etc/passwd"),
        (4, "/tmp/oyna-absolute-escape.txt"),
        (5, "a/b"),
        (6, ".."),
        (7, ".hidden"),
        (8, long.as_str()),
    ];
    for (id, name) in hostile {
        tls.write_all(&offer(id, &[(name, 4)]))
            .await
            .expect("offer");
        let (kind, payload) = next_packet(&mut tls).await;
        assert_eq!(kind, TYPE_FILE_REPLY, "{name:?}");
        assert_eq!(
            FileReply::decode(&payload).expect("reply").status,
            ReplyStatus::BadName.wire_id(),
            "{name:?}"
        );
    }
    assert!(
        !outside.exists(),
        "nothing may be written outside the folder"
    );
    assert!(!Path::new("/tmp/oyna-absolute-escape.txt").exists());
    assert_eq!(names_in(downloads.path()), ["report (2).pdf", "report.pdf"]);

    // --- 4. An interrupted transfer leaves no partial. ---------------------
    tls.write_all(&offer(9, &[("interrupted.bin", 100_000)]))
        .await
        .expect("offer");
    assert_eq!(
        FileReply::decode(&next_packet(&mut tls).await.1)
            .expect("reply")
            .status,
        ReplyStatus::Accepted.wire_id()
    );
    tls.write_all(&data(9, 0, 0, &[7u8; 16_384]))
        .await
        .expect("data");
    // Wait until the partial exists, then kill the session.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !names_in(downloads.path())
        .iter()
        .any(|name| name.contains("oynapart"))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the partial file never appeared: {:?}",
            names_in(downloads.path())
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(tls);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while names_in(downloads.path())
        .iter()
        .any(|name| name.contains("oynapart"))
    {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the partial file survived the session: {:?}",
            names_in(downloads.path())
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        names_in(downloads.path()),
        ["report (2).pdf", "report.pdf"],
        "an interrupted transfer leaves nothing"
    );
    assert!(!downloads.path().join("interrupted.bin").exists());

    // --- 5. A device without `files` is offered nothing. -------------------
    {
        let mut trust = acceptor.runtime().trust().lock().expect("trust store");
        trust
            .set_permissions(&viewer_key, Permissions::VIEW.union(Permissions::CONTROL))
            .expect("drop the file permission");
    }
    let (mut tls, capabilities) = trusted_session(port, &viewer).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("JSON");
    assert!(json.get("files").is_none(), "no files capability: {json}");

    tls.write_all(&offer(10, &[("sneaky.txt", 4)]))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut tls).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    let reply = FileReply::decode(&payload).expect("reply");
    assert_eq!(reply.transfer_id, 10);
    assert_eq!(reply.status, ReplyStatus::NoPermission.wire_id());
    // Data sent anyway is ignored: nothing is written and nothing answers.
    tls.write_all(&data(10, 0, 0, b"sneaky"))
        .await
        .expect("data");
    sync(&mut tls, 1).await;
    assert!(!downloads.path().join("sneaky.txt").exists());

    // --- 6. A cancel from the viewer deletes the partial. ------------------
    {
        let mut trust = acceptor.runtime().trust().lock().expect("trust store");
        trust
            .set_permissions(&viewer_key, Permissions::ALL_PERSONAL)
            .expect("restore the file permission");
    }
    drop(tls);
    let (mut tls, _capabilities) = trusted_session(port, &viewer).await;
    tls.write_all(&offer(11, &[("cancelled.bin", 50_000)]))
        .await
        .expect("offer");
    assert_eq!(
        FileReply::decode(&next_packet(&mut tls).await.1)
            .expect("reply")
            .status,
        ReplyStatus::Accepted.wire_id()
    );
    tls.write_all(&data(11, 0, 0, &[1u8; 1024]))
        .await
        .expect("data");
    tls.write_all(&packet(
        TYPE_FILE_CANCEL,
        0,
        &oyna_protocol::files::codec::cancel_payload(11, CancelReason::User),
    ))
    .await
    .expect("cancel");
    sync(&mut tls, 2).await;
    assert_eq!(
        names_in(downloads.path()),
        ["report (2).pdf", "report.pdf"],
        "a cancel leaves nothing"
    );
    assert!(!downloads.path().join("cancelled.bin").exists());

    drop(tls);
    shutdown.send(true).expect("stop the host");
    tokio::time::sleep(Duration::from_millis(150)).await;
}
