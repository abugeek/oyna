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
use oyna_core::{Platform, StoreMode};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_viewer::{Auth, ConnectRequest, ViewerRuntime};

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
    // A pinned-code client is not a device-identity session, so it never sees
    // the MAC address even though the host has wake details.
    let collected = sink
        .wait_for("the pinned channel's capabilities", |seen| {
            seen.features.is_some()
        })
        .await;
    assert!(
        collected.features.and_then(|f| f.wake).is_none(),
        "wake details are for trusted devices only"
    );

    handle.close();
    host.stop().await;
}
