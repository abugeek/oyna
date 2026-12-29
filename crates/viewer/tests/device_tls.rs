//! The device-TLS path, with two temporary identities and no Keychain.
//!
//! What has to be true for the WinUI viewer: a device that paired once is
//! served on later connections over mutual TLS, with the OYN1 session inside
//! it. This test builds both identities in temporary directories with the
//! in-memory key store (the Swift host and `oyna-host` use the platform store,
//! which is not what is under test), pairs them through the real acceptor, and
//! then connects with `Auth::Device` and receives video over TLS.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{DeviceId, PairedPeer, PairingTier, Platform};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_viewer::{Auth, ConnectRequest, Rejection, ViewerError, ViewerRuntime};

/// Stands in for the person comparing the six digits on both screens.
struct AcceptCodes;

impl PairingPrompt for AcceptCodes {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Accept(PairingTier::Mine) })
    }
}

fn runtime(directory: &Path, name: &str) -> Arc<DeviceRuntime> {
    Arc::new(
        DeviceRuntime::open(
            directory,
            Arc::new(MemoryKeyStore::new()),
            name,
            Platform::Unknown,
        )
        .expect("device identity"),
    )
}

fn peer_of(runtime: &DeviceRuntime, name: &str) -> PairedPeer {
    let key = <[u8; 32]>::try_from(runtime.identity().public_key()).expect("32-byte key");
    PairedPeer {
        public_key: key,
        device_id: DeviceId::from_public_key(&key),
        name: name.to_string(),
        platform: Platform::Unknown,
    }
}

#[tokio::test]
async fn a_paired_device_streams_over_tls() {
    let host_directory = tempfile::tempdir().expect("host dir");
    let viewer_directory = tempfile::tempdir().expect("viewer dir");

    let host_runtime = runtime(host_directory.path(), "Test host");
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&host_runtime),
        None,
        Arc::new(AcceptCodes),
    ));
    acceptor.open_pairing_offer();
    let host = support::start_host(support::HostOptions {
        device: Some(Arc::clone(&acceptor)),
        ..support::HostOptions::default()
    })
    .await;

    let viewer = runtime(viewer_directory.path(), "Test viewer");

    // 1. Pair through the running host's acceptor.
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
        .await
        .expect("connect for pairing");
    let paired = tokio::time::timeout(
        Duration::from_secs(20),
        oyna_device::pair_with(stream, &viewer, &AcceptCodes),
    )
    .await
    .expect("pairing does not hang")
    .expect("pairing succeeds");
    assert_eq!(paired.name, "Test host");
    assert_eq!(
        paired.public_key,
        host_runtime.identity().public_key(),
        "the viewer pinned the host's identity key"
    );
    // The host stores the viewer when it processes the confirmation, which can
    // be a moment after the viewer's side returns.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while acceptor.trusted_device_count() != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "the host did not store the viewer"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 2. Connect as the trusted device: TLS, hello, ack, video.
    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.auth = Auth::Device;
    request.width = 640;
    request.height = 360;
    request.fps = 30;

    let handle = ViewerRuntime::with_device(Arc::clone(&viewer))
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the trusted device is served");

    assert!(handle.info().encrypted, "the control stream is TLS");
    assert_eq!(handle.info().transport_name(), "tls");
    assert_eq!((handle.info().width, handle.info().height), (640, 360));
    let collected = sink
        .wait_for("a keyframe over TLS", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;
    let keyframe = collected
        .video
        .iter()
        .find(|frame| frame.keyframe)
        .expect("keyframe");
    assert_eq!(
        keyframe.data,
        support::clip()[0].data,
        "the OYN1 session inside TLS carries the same access units"
    );

    // Plan 17 WK2: a trusted device is offered the host's wake details, and
    // the viewer stores them with the host's record so a later attempt can
    // find them without a live session.
    let collected = sink
        .wait_for("a capabilities document", |seen| seen.features.is_some())
        .await;
    let wake = collected
        .features
        .and_then(|features| features.wake)
        .expect("a trusted host offers wake details");
    assert_eq!(wake.version, 1);
    assert_eq!(wake.interfaces.len(), 1);
    assert_eq!(wake.interfaces[0].mac, "3c:22:fb:12:34:56");
    assert_eq!(wake.interfaces[0].broadcast, "192.168.1.255");
    let mut host_key = [0u8; 32];
    host_key.copy_from_slice(host_runtime.identity().public_key());
    let stored = viewer
        .trust()
        .lock()
        .expect("trust store")
        .wake_for(&host_key)
        .cloned()
        .expect("stored with the trusted device");
    assert_eq!(stored.interfaces[0].mac, "3c:22:fb:12:34:56");

    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn a_pinned_code_session_works_without_an_identity() {
    let directory = tempfile::tempdir().expect("identity dir");
    let path = directory.path().join("pairing.key");
    let identity = oyna_pairing::HostIdentity::load_or_create(&path).expect("host pinned identity");
    let code = std::fs::read_to_string(&path).expect("the code the host prints");
    let key = oyna_pairing::PairingKey::parse(&code).expect("pairing code");
    assert_eq!(&key, identity.pairing_key());

    let host = support::start_host(support::HostOptions {
        pinned_code: Some(path.to_string_lossy().into_owned()),
        ..support::HostOptions::default()
    })
    .await;

    let sink = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.auth = Auth::Pinned(key);
    request.width = 640;
    request.height = 360;

    let handle = ViewerRuntime::new()
        .connect(
            &request,
            Arc::clone(&sink) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the pinned code authenticates the host");
    assert!(handle.info().encrypted, "the pinned channel is TLS");
    assert_eq!(handle.info().transport_name(), "tls");
    sink.wait_for("a keyframe over the pinned channel", |seen| {
        seen.video.iter().any(|frame| frame.keyframe)
    })
    .await;
    handle.close();
    host.stop().await;
}

#[tokio::test]
async fn a_paired_device_resumes_tls_session_ticket_on_second_connection() {
    let host_directory = tempfile::tempdir().expect("host dir");
    let viewer_directory = tempfile::tempdir().expect("viewer dir");

    let host_runtime = runtime(host_directory.path(), "Test host");
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&host_runtime),
        None,
        Arc::new(AcceptCodes),
    ));
    acceptor.open_pairing_offer();
    let host = support::start_host(support::HostOptions {
        device: Some(Arc::clone(&acceptor)),
        ..support::HostOptions::default()
    })
    .await;

    let viewer = runtime(viewer_directory.path(), "Test viewer");

    // 1. Pair through the running host's acceptor.
    let stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
        .await
        .expect("connect for pairing");
    let _paired = tokio::time::timeout(
        Duration::from_secs(20),
        oyna_device::pair_with(stream, &viewer, &AcceptCodes),
    )
    .await
    .expect("pairing does not hang")
    .expect("pairing succeeds");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while acceptor.trusted_device_count() != 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "the host did not store the viewer"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.auth = Auth::Device;
    request.width = 640;
    request.height = 360;
    request.fps = 30;

    let viewer_runtime = ViewerRuntime::with_device(Arc::clone(&viewer));

    // 2. Connection 1: Full handshake (not resumed).
    let sink1 = Arc::new(support::RecordingSink::default());
    let handle1 = viewer_runtime
        .connect(
            &request,
            Arc::clone(&sink1) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("first connection succeeds");

    assert!(
        !handle1.info().tls_resumed,
        "first connection is a full handshake"
    );
    assert!(handle1.info().connect_duration_ms > 0);

    // Wait for at least one keyframe so the client reads post-handshake TLS tickets from host
    sink1
        .wait_for("a keyframe over TLS", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;

    handle1.close();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 3. Connection 2: Resumed handshake via session ticket (Phase 2 D8).
    let sink2 = Arc::new(support::RecordingSink::default());
    let handle2 = viewer_runtime
        .connect(
            &request,
            Arc::clone(&sink2) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("second connection succeeds");

    assert!(
        handle2.info().tls_resumed,
        "second connection resumes via TLS session ticket"
    );
    assert!(handle2.info().connect_duration_ms > 0);
    assert!(handle2.metrics().tls_resumed);

    sink2
        .wait_for("a keyframe over resumed TLS", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;

    handle2.close();
    host.stop().await;
}

#[tokio::test]
async fn session_takeover_and_take_back_reclaims_stream() {
    let host_directory = tempfile::tempdir().expect("host dir");
    let first_viewer_dir = tempfile::tempdir().expect("first viewer dir");
    let second_viewer_dir = tempfile::tempdir().expect("second viewer dir");

    let host_runtime = runtime(host_directory.path(), "Test Host");
    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&host_runtime),
        None,
        Arc::new(AcceptCodes),
    ));
    acceptor.open_pairing_offer();
    let host = support::start_host(support::HostOptions {
        device: Some(Arc::clone(&acceptor)),
        max_viewers: Some(1),
        ..support::HostOptions::default()
    })
    .await;

    let viewer_a = runtime(first_viewer_dir.path(), "Device A");
    let viewer_b = runtime(second_viewer_dir.path(), "Device B");

    // 1. Pair Device A through running host's acceptor
    let stream_a = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
        .await
        .expect("connect for pairing A");
    let _paired_a = tokio::time::timeout(
        Duration::from_secs(20),
        oyna_device::pair_with(stream_a, &viewer_a, &AcceptCodes),
    )
    .await
    .expect("pairing A does not hang")
    .expect("pairing A succeeds");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while acceptor.trusted_device_count() < 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "host did not store viewer A"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 2. Pair Device B through running host's acceptor
    acceptor.open_pairing_offer();
    let stream_b = tokio::net::TcpStream::connect(("127.0.0.1", host.port))
        .await
        .expect("connect for pairing B");
    let _paired_b = tokio::time::timeout(
        Duration::from_secs(20),
        oyna_device::pair_with(stream_b, &viewer_b, &AcceptCodes),
    )
    .await
    .expect("pairing B does not hang")
    .expect("pairing B succeeds");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while acceptor.trusted_device_count() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "host did not store viewer B"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // 3. Device A connects first (takeover: false)
    let sink_a1 = Arc::new(support::RecordingSink::default());
    let mut request_a = ConnectRequest::new("127.0.0.1", host.port);
    request_a.auth = Auth::Device;
    request_a.width = 640;
    request_a.height = 360;
    request_a.fps = 30;

    let handle_a1 = ViewerRuntime::with_device(Arc::clone(&viewer_a))
        .connect(
            &request_a,
            Arc::clone(&sink_a1) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("Device A connects successfully");

    sink_a1
        .wait_for("Device A receives video", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;

    // 4. Device B tries to connect without takeover -> gets Rejected::InUse { holder: "Device A" }
    let sink_b_rejected = Arc::new(support::RecordingSink::default());
    let mut request_b = ConnectRequest::new("127.0.0.1", host.port);
    request_b.auth = Auth::Device;
    request_b.width = 640;
    request_b.height = 360;
    request_b.fps = 30;
    request_b.takeover = false;

    let in_use_result = ViewerRuntime::with_device(Arc::clone(&viewer_b))
        .connect(
            &request_b,
            Arc::clone(&sink_b_rejected) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await;

    match in_use_result {
        Err(ViewerError::Rejected {
            reason: Rejection::InUse { holder },
        }) => {
            assert_eq!(holder, "Device A", "holder name matches active device");
        }
        other => panic!("expected InUse rejection with holder 'Device A', got {other:?}"),
    }

    // 5. Device B reconnects with takeover = true ("Move Here")
    request_b.takeover = true;
    let sink_b = Arc::new(support::RecordingSink::default());
    let handle_b = ViewerRuntime::with_device(Arc::clone(&viewer_b))
        .connect(
            &request_b,
            Arc::clone(&sink_b) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("Device B takeover succeeds");

    sink_b
        .wait_for("Device B receives video", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;

    // Device A receives takeover notice: "Taken over by Device B"
    sink_a1
        .wait_for("Device A receives takeover notice", |seen| {
            seen.notices.iter().any(|n| n.contains("Device B"))
        })
        .await;

    // Device A's connection is closed by host
    sink_a1
        .wait_for("Device A session closed after takeover", |seen| {
            seen.closed.is_some()
        })
        .await;

    // 6. Device A reconnects with takeover = true ("Take Back")
    request_a.takeover = true;
    let sink_a2 = Arc::new(support::RecordingSink::default());
    let handle_a2 = ViewerRuntime::with_device(Arc::clone(&viewer_a))
        .connect(
            &request_a,
            Arc::clone(&sink_a2) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("Device A take back succeeds");

    sink_a2
        .wait_for("Device A receives video again", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;

    // Device B receives takeover notice: "Taken over by Device A"
    sink_b
        .wait_for("Device B receives takeover notice", |seen| {
            seen.notices.iter().any(|n| n.contains("Device A"))
        })
        .await;

    // Device B's connection is closed by host
    sink_b
        .wait_for("Device B session closed after takeover", |seen| {
            seen.closed.is_some()
        })
        .await;

    handle_a1.close();
    handle_b.close();
    handle_a2.close();
    host.stop().await;
}

#[tokio::test]
async fn session_fast_resume_with_token_restores_session() {
    let host_directory = tempfile::tempdir().expect("host dir");
    let viewer_directory = tempfile::tempdir().expect("viewer dir");

    let host_runtime = runtime(host_directory.path(), "Test host");
    let viewer_runtime = runtime(viewer_directory.path(), "Test viewer");

    let host_peer = peer_of(&host_runtime, "Test host");
    let viewer_peer = peer_of(&viewer_runtime, "Test viewer");

    host_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(
            &viewer_peer,
            Platform::Unknown,
            oyna_core::DeviceKind::Personal,
            1,
        )
        .expect("host trusts viewer");
    viewer_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(
            &host_peer,
            Platform::Unknown,
            oyna_core::DeviceKind::Personal,
            1,
        )
        .expect("viewer trusts host");

    let acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&host_runtime),
        None,
        Arc::new(AcceptCodes),
    ));

    let host = support::start_host(support::HostOptions {
        device: Some(Arc::clone(&acceptor)),
        ..support::HostOptions::default()
    })
    .await;

    // 1. Initial connection
    let sink1 = Arc::new(support::RecordingSink::default());
    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.auth = Auth::Device;
    let handle1 = ViewerRuntime::with_device(Arc::clone(&viewer_runtime))
        .connect(
            &request,
            Arc::clone(&sink1) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("initial connect succeeds");

    sink1
        .wait_for("initial video keyframe", |seen| {
            seen.video.iter().any(|f| f.keyframe)
        })
        .await;

    // Retrieve resume token issued by host
    let mut token = None;
    for _ in 0..50 {
        if let Some(t) = handle1.take_resume_token() {
            token = Some(t);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let token = token.expect("host issued fast resume token");
    assert_ne!(token, [0u8; 32]);

    handle1.close();
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 2. Reconnect with resume token
    let sink2 = Arc::new(support::RecordingSink::default());
    request.resume_token = Some(token);
    let handle2 = ViewerRuntime::with_device(Arc::clone(&viewer_runtime))
        .connect(
            &request,
            Arc::clone(&sink2) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("reconnect with fast resume token succeeds");

    sink2
        .wait_for("resumed video keyframe", |seen| {
            seen.video.iter().any(|f| f.keyframe)
        })
        .await;

    handle2.close();
    host.stop().await;
}

#[tokio::test]
async fn listen_delivers_only_from_the_selected_personal_device() {
    let dir = tempfile::tempdir().unwrap();
    let source = runtime(&dir.path().join("source"), "source");
    let listener = runtime(&dir.path().join("listener"), "listener");
    let other = runtime(&dir.path().join("other"), "other");
    let expected = peer_of(&source, "source");
    let wrong = peer_of(&other, "other");
    for (device, peer) in [
        (&source, &peer_of(&listener, "listener")),
        (&listener, &expected),
        (&listener, &wrong),
    ] {
        device
            .trust()
            .lock()
            .unwrap()
            .add_paired(peer, Platform::Unknown, oyna_core::DeviceKind::Personal, 1)
            .unwrap();
    }
    let host = support::start_host(support::HostOptions {
        device: Some(Arc::new(HostAcceptor::new(
            source,
            None,
            Arc::new(AcceptCodes),
        ))),
        audio: true,
        ..Default::default()
    })
    .await;
    let viewer = ViewerRuntime::with_device(listener);
    let mismatch = viewer
        .listen("127.0.0.1", host.port, wrong.public_key, |_| {
            panic!("wrong device")
        })
        .await;
    assert_eq!(mismatch.unwrap_err(), "unexpected audio source");
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    {
        let listening = viewer.listen("127.0.0.1", host.port, expected.public_key, |packet| {
            let _ = tx.try_send(packet.data.to_vec());
        });
        tokio::select! {
            packet = rx.recv() => assert_eq!(packet.unwrap(), support::OPUS_FRAMES[0]),
            result = listening => panic!("listener ended early: {result:?}"),
            () = tokio::time::sleep(Duration::from_secs(5)) => panic!("no audio"),
        }
    }
    assert_eq!(host.input_events(), Vec::<String>::new());
    host.stop().await;
}
