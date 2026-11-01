//! The viewer half of file drop (plan 06 M5), against the real host engine.
//!
//! The engine, admission, the `files` permission, the OYN1 session, the
//! sans-IO receiver, the `openat`/`O_NOFOLLOW` Unix sink and the viewer's
//! sender are all production code. Only the platform edges are fakes: the
//! display replays a clip, input is recorded, and the destination is a tempdir
//! instead of `~/Downloads/Oyna`.
//!
//! What is asserted:
//!
//! 1. one file lands byte for byte, with matching hashes on both sides;
//! 2. several files in one offer arrive in index order, including an empty one;
//! 3. a device without the `files` permission is refused and creates nothing;
//! 4. a symlink, a directory and a missing file are refused before any bytes
//!    are sent;
//! 5. `cancel()` mid-transfer leaves no partial and no final file at the host;
//! 6. the credit window is never exceeded, measured from the sender's own
//!    `sent` and acknowledged `written` counters.
#![cfg(unix)]
// Integration tests assert with `expect`; a failure is the report.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{Permissions, Platform, StoreMode};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_viewer::{
    Auth, ConnectRequest, FilePacing, FileProgress, FileSendOptions, FileTransferError,
    FileTransferListener, FileTransferSnapshot, HostFiles, LocalPathError, SessionHandle,
    SessionSink, TransferOutcome, ViewerError, ViewerRuntime,
};

/// Stands in for the person comparing the six digits on both screens.
struct AcceptCodes;

impl PairingPrompt for AcceptCodes {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Accept })
    }
}

fn runtime(directory: &Path, name: &str) -> Arc<DeviceRuntime> {
    Arc::new(
        DeviceRuntime::open(
            directory,
            Arc::new(MemoryKeyStore::new()),
            StoreMode::Personal,
            name,
            Platform::Unknown,
        )
        .expect("device identity"),
    )
}

/// A host with a real file sink in a tempdir, and a paired device.
struct Harness {
    host: support::Host,
    acceptor: Arc<HostAcceptor>,
    viewer: Arc<DeviceRuntime>,
    destination: tempfile::TempDir,
    /// The identity directory must outlive the runtimes (the viewer's is held
    /// by `DeviceRuntime`, so only the host's needs a field here).
    host_directory: tempfile::TempDir,
    _viewer_directory: tempfile::TempDir,
}

impl Harness {
    async fn start() -> Self {
        let host_directory = tempfile::tempdir().expect("host dir");
        let viewer_directory = tempfile::tempdir().expect("viewer dir");
        let destination = tempfile::tempdir().expect("destination");

        let host_runtime = runtime(host_directory.path(), "Test host");
        let acceptor = Arc::new(HostAcceptor::new(
            Arc::clone(&host_runtime),
            None,
            Arc::new(AcceptCodes),
        ));
        acceptor.open_pairing_offer();
        let host = support::start_host(support::HostOptions {
            device: Some(Arc::clone(&acceptor)),
            files_dir: Some(destination.path().to_path_buf()),
            ..support::HostOptions::default()
        })
        .await;

        let viewer = runtime(viewer_directory.path(), "Test viewer");
        let stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("connect for pairing");
        tokio::time::timeout(
            Duration::from_secs(20),
            oyna_device::pair_with(stream, &viewer, &AcceptCodes),
        )
        .await
        .expect("pairing does not hang")
        .expect("pairing succeeds");

        let deadline = Instant::now() + Duration::from_secs(5);
        while acceptor.trusted_device_count() != 1 {
            assert!(
                Instant::now() < deadline,
                "the host did not store the viewer"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        Self {
            host,
            acceptor,
            viewer,
            destination,
            host_directory,
            _viewer_directory: viewer_directory,
        }
    }

    /// Connects as the paired device and waits until the capabilities document
    /// (with or without `files`) has arrived.
    async fn connect(&self) -> (SessionHandle, Arc<support::RecordingSink>) {
        let sink = Arc::new(support::RecordingSink::default());
        let mut request = ConnectRequest::new("127.0.0.1", self.host.port);
        request.auth = Auth::Device;
        request.width = 640;
        request.height = 360;
        request.fps = 30;
        let handle = ViewerRuntime::with_device(Arc::clone(&self.viewer))
            .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
            .await
            .expect("the trusted device is served");
        sink.wait_for("the capabilities document", |seen| seen.features.is_some())
            .await;
        (handle, sink)
    }

    fn viewer_key(&self) -> [u8; 32] {
        self.viewer
            .identity()
            .public_key()
            .try_into()
            .expect("a 32-byte public key")
    }

    fn set_permissions(&self, permissions: Permissions) {
        let mut trust = self.acceptor.runtime().trust().lock().expect("trust store");
        trust
            .set_permissions(&self.viewer_key(), permissions)
            .expect("change the device's permissions");
    }

    /// Files the host saved, sorted, with no partials.
    fn saved(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.destination.path())
            .expect("list the destination")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    async fn stop(self) {
        self.host.stop().await;
    }
}

/// FNV-1a: an independent hash on both sides without a test dependency.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn write(path: &Path, contents: &[u8]) {
    std::fs::write(path, contents).expect("write the fixture");
}

/// One callback a listener saw.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    Started,
    Progress {
        file_index: u16,
        name: String,
        sent: u64,
        in_flight: u64,
    },
    Finished(TransferOutcome),
}

/// Records every callback, so a test can assert on the order and the numbers.
#[derive(Debug, Default)]
struct RecordingListener {
    seen: Mutex<Vec<Seen>>,
}

impl RecordingListener {
    fn calls(&self) -> usize {
        self.seen.lock().expect("listener lock").len()
    }

    fn snapshot(&self) -> Vec<Seen> {
        self.seen.lock().expect("listener lock").clone()
    }

    /// The largest gap between bytes handed to the connection and bytes the
    /// host acknowledged writing: the transfer's in-flight window.
    fn max_in_flight(&self) -> u64 {
        self.snapshot()
            .into_iter()
            .filter_map(|seen| match seen {
                Seen::Progress { in_flight, .. } => Some(in_flight),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    async fn wait_for<F>(&self, what: &str, predicate: F)
    where
        F: Fn(&[Seen]) -> bool,
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if predicate(&self.snapshot()) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; saw {:?}",
                self.snapshot()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl FileTransferListener for RecordingListener {
    fn on_started(&self, _snapshot: &FileTransferSnapshot) {
        self.seen.lock().expect("listener lock").push(Seen::Started);
    }

    fn on_progress(&self, progress: FileProgress<'_>) {
        self.seen
            .lock()
            .expect("listener lock")
            .push(Seen::Progress {
                file_index: progress.file_index,
                name: progress.name.to_owned(),
                sent: progress.sent,
                in_flight: progress.sent_total - progress.written_total,
            });
    }

    fn on_finished(&self, outcome: &TransferOutcome) {
        self.seen
            .lock()
            .expect("listener lock")
            .push(Seen::Finished(outcome.clone()));
    }
}

fn options(pacing: FilePacing) -> FileSendOptions {
    FileSendOptions { pacing }
}

/// Waits until the destination holds nothing (no final file, no partial) or
/// fails after `what`.
async fn wait_for_empty(destination: &Path, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let entries = std::fs::read_dir(destination)
            .expect("list the destination")
            .count();
        if entries == 0 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: {entries} entries survived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn local_error(error: ViewerError) -> FileTransferError {
    match error {
        ViewerError::FileTransfer { reason } => reason,
        other => panic!("expected a file transfer error, got {other}"),
    }
}

#[tokio::test]
async fn a_single_file_lands_byte_identical() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;
    let files = handle
        .files_capability()
        .expect("the host advertises files");
    assert_eq!(files.version, 1);
    assert_eq!(files.chunk, 16_384);
    assert_eq!(files.max_files, 256);
    assert_eq!(files.max_transfer_bytes, 17_179_869_184);
    assert_eq!(files.window, 1_048_576);

    // 300 KB: many chunks, below half a window so credit arrives at the end.
    let body: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let source = harness.host_directory.path().join("report.pdf");
    write(&source, &body);

    let listener = Arc::new(RecordingListener::default());
    let transfer = handle
        .send_files(
            [&source],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
        )
        .expect("the offer is accepted locally");

    let outcome = tokio::time::timeout(Duration::from_secs(20), transfer.wait())
        .await
        .expect("the transfer finishes in time");
    assert_eq!(outcome, TransferOutcome::Complete { saved: 1 }, "{outcome}");

    let saved = std::fs::read(harness.destination.path().join("report.pdf")).expect("the file");
    assert_eq!(saved.len(), body.len());
    assert_eq!(fnv1a(&saved), fnv1a(&body), "byte-identical");
    assert_eq!(harness.saved(), ["report.pdf"], "no partial is left behind");

    let progress = transfer.progress();
    assert_eq!(progress.transfer_id, 1);
    assert_eq!(progress.sent_bytes, body.len() as u64);
    assert_eq!(progress.written_bytes, body.len() as u64);
    assert!(listener.calls() > 1, "started, progress and finished");
    assert!(matches!(listener.snapshot().first(), Some(Seen::Started)));
    assert!(matches!(
        listener.snapshot().last(),
        Some(Seen::Finished(TransferOutcome::Complete { .. }))
    ));

    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn several_files_in_one_offer_arrive_in_order() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;

    let first = b"first file\n".to_vec();
    // 70 KB: more than four chunks, so the second file is not a single write.
    let second: Vec<u8> = (0..70_000u32).map(|n| (n % 97) as u8).collect();
    let sources = [
        harness.host_directory.path().join("alpha.txt"),
        harness.host_directory.path().join("beta.bin"),
        harness.host_directory.path().join("empty.log"),
    ];
    write(&sources[0], &first);
    write(&sources[1], &second);
    write(&sources[2], b"");

    let listener = Arc::new(RecordingListener::default());
    let transfer = handle
        .send_files_with(
            sources.iter(),
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
            options(FilePacing::Off),
        )
        .expect("three files are offered");

    let outcome = tokio::time::timeout(Duration::from_secs(20), transfer.wait())
        .await
        .expect("the transfer finishes in time");
    assert_eq!(outcome, TransferOutcome::Complete { saved: 3 }, "{outcome}");

    assert_eq!(
        harness.saved(),
        ["alpha.txt", "beta.bin", "empty.log"],
        "every file, including the empty one"
    );
    assert_eq!(
        std::fs::read(harness.destination.path().join("alpha.txt")).expect("alpha"),
        first
    );
    assert_eq!(
        std::fs::read(harness.destination.path().join("beta.bin")).expect("beta"),
        second
    );
    assert_eq!(
        std::fs::read(harness.destination.path().join("empty.log")).expect("empty"),
        Vec::<u8>::new()
    );

    // Progress is per file, in offer order, and never goes backwards within a
    // file: the sender walks index 0, then 1, then 2.
    let mut last_index = 0u16;
    let mut last_sent = 0u64;
    let mut indices = Vec::new();
    for seen in listener.snapshot() {
        if let Seen::Progress {
            file_index, sent, ..
        } = seen
        {
            if file_index != last_index {
                assert!(file_index > last_index, "indices moved backwards");
                last_index = file_index;
                last_sent = 0;
            }
            assert!(sent >= last_sent, "progress went backwards in one file");
            last_sent = sent;
            if indices.last() != Some(&file_index) {
                indices.push(file_index);
            }
        }
    }
    assert_eq!(indices, [0, 1], "the empty file sends no data");

    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn a_device_without_the_file_permission_is_refused_and_creates_nothing() {
    let harness = Harness::start().await;
    // Revoke `files`; `control` stays, so the viewer is still served.
    harness.set_permissions(Permissions::VIEW.union(Permissions::CONTROL));

    let (handle, _sink) = harness.connect().await;
    assert!(
        handle.files_capability().is_none(),
        "no file capability without the permission"
    );

    let source = harness.host_directory.path().join("sneaky.txt");
    write(&source, b"sneaky");
    let listener = Arc::new(RecordingListener::default());
    let error = handle
        .send_files(
            [&source],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
        )
        .expect_err("a device without `files` cannot send");
    match local_error(error) {
        FileTransferError::NotPermitted => {}
        other => panic!("expected a permission refusal, got {other}"),
    }
    // Nothing was offered, so the listener never hears about a transfer.
    assert_eq!(listener.calls(), 0);
    assert_eq!(harness.saved(), Vec::<String>::new());
    assert!(!harness.destination.path().join("sneaky.txt").exists());

    // The same device can still take screenshots, so the session is healthy.
    assert!(!handle.is_closed());
    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn hostile_local_paths_are_refused_before_any_bytes_are_sent() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;

    let outside = harness.host_directory.path().join("outside.txt");
    write(&outside, b"do not send");
    let link = harness.host_directory.path().join("innocent.txt");
    std::os::unix::fs::symlink(&outside, &link).expect("symlink");
    let directory = harness.host_directory.path().join("a-folder");
    std::fs::create_dir(&directory).expect("mkdir");
    let missing = harness.host_directory.path().join("missing.txt");

    for (path, expected) in [
        (&link, LocalPathError::Symlink),
        (&directory, LocalPathError::NotAFile),
        (&missing, LocalPathError::Missing),
    ] {
        let listener = Arc::new(RecordingListener::default());
        let error = handle
            .send_files_with(
                [path],
                Arc::clone(&listener) as Arc<dyn FileTransferListener>,
                options(FilePacing::Off),
            )
            .expect_err("the path is refused");
        match local_error(error) {
            FileTransferError::LocalPath { reason, .. } => assert_eq!(reason, expected),
            other => panic!("expected a local path refusal, got {other}"),
        }
        assert_eq!(listener.calls(), 0, "no transfer was started");
    }
    assert_eq!(harness.saved(), Vec::<String>::new());

    // A valid file still works afterwards: the refusals left no state behind.
    let good = harness.host_directory.path().join("good.txt");
    write(&good, b"payload");
    let listener = Arc::new(RecordingListener::default());
    let transfer = handle
        .send_files(
            [&good],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
        )
        .expect("a regular file is accepted");
    let outcome = tokio::time::timeout(Duration::from_secs(20), transfer.wait())
        .await
        .expect("the transfer finishes in time");
    assert_eq!(outcome, TransferOutcome::Complete { saved: 1 });
    assert_eq!(harness.saved(), ["good.txt"]);

    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn cancel_mid_transfer_leaves_no_partial_at_the_host() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;

    // 256 KiB at 32 KiB/s: eight seconds unpaced would be plenty of time to
    // cancel after the first chunk.
    let body = vec![0xA5u8; 256 * 1024];
    let source = harness.host_directory.path().join("cancelled.bin");
    write(&source, &body);

    let listener = Arc::new(RecordingListener::default());
    let transfer = handle
        .send_files_with(
            [&source],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
            options(FilePacing::Limit(32 * 1024)),
        )
        .expect("the offer is accepted locally");

    // Wait until some data has actually reached the host, then cancel while it
    // is still running.
    listener
        .wait_for("the transfer to start moving", |seen| {
            seen.iter().any(|event| {
                matches!(
                    event,
                    Seen::Progress { sent, .. } if *sent > 0 && *sent < body.len() as u64
                )
            })
        })
        .await;
    transfer.cancel();

    let outcome = tokio::time::timeout(Duration::from_secs(20), transfer.wait())
        .await
        .expect("the cancel is noticed");
    assert_eq!(outcome, TransferOutcome::Cancelled, "{outcome}");

    // The host deletes the partial file it had already opened.
    wait_for_empty(harness.destination.path(), "after a cancel").await;
    assert_eq!(harness.saved(), Vec::<String>::new());

    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn the_credit_window_is_never_exceeded() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;
    let files = handle
        .files_capability()
        .expect("the host advertises files");
    let window = u64::from(files.window);

    // 2.5 MB: several windows of data, so credit really slides mid-transfer.
    let body: Vec<u8> = (0..2_500_000u32).map(|n| (n % 241) as u8).collect();
    let source = harness.host_directory.path().join("large.bin");
    write(&source, &body);

    let listener = Arc::new(RecordingListener::default());
    let transfer = handle
        .send_files(
            [&source],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
        )
        .expect("the offer is accepted locally");
    let outcome = tokio::time::timeout(Duration::from_secs(30), transfer.wait())
        .await
        .expect("the transfer finishes in time");
    assert_eq!(outcome, TransferOutcome::Complete { saved: 1 }, "{outcome}");

    // Every progress event was inside the window the host granted, and credit
    // really came back during the transfer (not only at the end).
    let seen = listener.snapshot();
    let max = listener.max_in_flight();
    assert!(
        max <= window,
        "{max} bytes were in flight, above the {window}-byte window"
    );
    assert!(
        seen.iter().any(|event| matches!(
            event,
            Seen::Progress { in_flight, .. } if *in_flight > 0 && *in_flight < window
        )),
        "credit must flow mid-transfer, not only at the end"
    );
    assert!(
        seen.iter().any(|event| matches!(
            event,
            Seen::Progress { sent, .. } if *sent >= body.len() as u64
        )),
        "the whole file is reported"
    );
    let progress = transfer.progress();
    assert_eq!(progress.sent_bytes, body.len() as u64);
    assert_eq!(progress.written_bytes, body.len() as u64);
    assert_eq!(
        fnv1a(&std::fs::read(harness.destination.path().join("large.bin")).expect("saved")),
        fnv1a(&body)
    );

    handle.close();
    harness.stop().await;
}

#[tokio::test]
async fn a_second_transfer_while_one_runs_is_refused_locally() {
    let harness = Harness::start().await;
    let (handle, _sink) = harness.connect().await;

    let body = vec![0x11u8; 128 * 1024];
    let source = harness.host_directory.path().join("first.bin");
    write(&source, &body);

    let listener = Arc::new(RecordingListener::default());
    let first = handle
        .send_files_with(
            [&source],
            Arc::clone(&listener) as Arc<dyn FileTransferListener>,
            options(FilePacing::Limit(32 * 1024)),
        )
        .expect("the first offer is accepted");
    listener
        .wait_for("the first transfer to start", |seen| !seen.is_empty())
        .await;

    let second = handle.send_files([&source], Arc::new(RecordingListener::default()));
    match second {
        Err(error) => match local_error(error) {
            FileTransferError::Busy => {}
            other => panic!("expected busy, got {other}"),
        },
        Ok(_) => panic!("a second transfer must not start"),
    }

    first.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(20), first.wait())
        .await
        .expect("the first transfer ends");
    assert_eq!(outcome, TransferOutcome::Cancelled);
    wait_for_empty(harness.destination.path(), "after the cancel").await;

    handle.close();
    harness.stop().await;
}

/// The capability the viewer reads is the one the host advertises, key for key.
#[test]
fn the_parsed_capability_matches_the_documented_limits() {
    let json = br#"{"version":1,"audio":false,"audioCodecs":[],"clipboard":true,
        "displays":[],"frameRateControl":true,"heartbeat":true,
        "files":{"version":1,"maxFileBytes":4294967296,"maxTransferBytes":17179869184,
        "maxFiles":256,"chunk":16384,"window":1048576}}"#;
    let features = oyna_viewer::HostFeatures::parse(json).expect("the document parses");
    let files: HostFiles = features.files.expect("a files object");
    assert!(files.is_usable());
    assert_eq!(files.max_file_bytes, 4_294_967_296);
    assert_eq!(files.max_transfer_bytes, 17_179_869_184);
    assert_eq!(files.max_files, 256);
    assert_eq!(files.chunk, 16_384);
    assert_eq!(files.window, 1_048_576);

    let without = oyna_viewer::HostFeatures::parse(br#"{"version":1}"#).expect("parses");
    assert!(without.files.is_none(), "no files key means no files");
}
