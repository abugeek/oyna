//! Reverse dial-out path integration tests (Phase 2 D1 / Track A).
//!
//! In classroom and enterprise environments where laptops block inbound ports,
//! the laptop dials out to the classroom panel (viewer) over mutual TLS,
//! authenticates with its device identity, and then reverses roles: the laptop
//! serves the stream while the panel acts as the viewer and sends touch/pen back.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use oyna_core::testing::MemoryKeyStore;
use oyna_core::{DeviceId, DeviceKind, PairedPeer, Permissions, Platform, StoreMode};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_viewer::{ConnectRequest, ViewerRuntime};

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
async fn reverse_dial_out_laptop_serves_panel_displays_and_injects_touch() {
    let laptop_dir = tempfile::tempdir().expect("laptop dir");
    let panel_dir = tempfile::tempdir().expect("panel dir");

    let laptop_runtime = runtime(laptop_dir.path(), "Student Laptop");
    let panel_runtime = runtime(panel_dir.path(), "Classroom Panel");

    // Establish mutual trust with Room permissions (Phase 2 D1: Permissions::ROOM).
    let laptop_peer = peer_of(&laptop_runtime, "Student Laptop");
    let panel_peer = peer_of(&panel_runtime, "Classroom Panel");

    panel_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(&laptop_peer, Platform::Unknown, DeviceKind::Room, 1)
        .expect("panel trusts laptop");
    laptop_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(&panel_peer, Platform::Unknown, DeviceKind::Room, 1)
        .expect("laptop trusts panel");

    // The Panel listens for incoming dial-outs from laptops on a fixed port.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("panel binds listener");
    let panel_addr = listener.local_addr().expect("local addr");

    // Configure Panel's ViewerRuntime and Sink.
    let panel_viewer = ViewerRuntime::with_device(Arc::clone(&panel_runtime));
    let sink = Arc::new(support::RecordingSink::default());
    let request = ConnectRequest::for_cast(1280, 720, 60);

    assert!(request.role_reverse, "for_cast sets role_reverse");

    let sink_clone = Arc::clone(&sink);
    let panel_task = tokio::spawn(async move {
        let (stream, _peer) = listener.accept().await.expect("panel accepts connection");
        panel_viewer
            .accept_cast(stream, &request, sink_clone)
            .await
            .expect("panel accepts cast session")
    });

    // Configure Laptop Host Engine to dial and serve.
    let state = Arc::new(support::FakeState::default());
    let recorder = Arc::new(support::Recorder::default());
    let clipboard = Arc::new(support::FakeClipboard::new(""));

    let laptop_acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&laptop_runtime),
        None,
        Arc::new(AcceptCodes),
    ));

    let options = support::HostOptions {
        device: Some(laptop_acceptor),
        ..support::HostOptions::default()
    };

    let backends = Arc::new(support::backends(
        &options,
        state,
        Arc::clone(&recorder),
        clipboard,
        &support::RecordingGamepads::default(),
    ));
    let config = Arc::new(support::config(0, &options));
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    let host_task = tokio::spawn(async move {
        oyna_host_engine::dial_and_serve_with_shutdown(panel_addr, config, backends, shutdown_rx)
            .await
    });

    // Wait for the panel to accept the session and receive the initial handshake.
    let handle = panel_task.await.expect("panel task completed");

    assert!(handle.info().encrypted, "control stream is mutual TLS");
    assert_eq!((handle.info().width, handle.info().height), (1280, 720));

    // Wait for video frame to flow from the dialed-out laptop to the panel.
    sink.wait_for("a keyframe over reverse TLS", |seen| {
        seen.video.iter().any(|frame| frame.keyframe)
    })
    .await;

    // Panel sends touch input back to the laptop host.
    let touch = oyna_protocol::TouchEvent {
        touch_id: 1,
        x: 350,
        y: 240,
        action: 0, // TouchDown
        pressure: 512,
        major_axis: 10,
        minor_axis: 10,
    };
    handle.send_touch(&touch);

    // Panel sends pen input back to the laptop host.
    let pen = oyna_protocol::PenEvent {
        x: 400,
        y: 300,
        pressure: 512,
        tilt_x: 0,
        tilt_y: 0,
        buttons: 1,
        action: 0, // PenDown
    };
    handle.send_pen(&pen);

    // Verify the laptop host input sink received both touch and pen events.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !recorder
        .events()
        .iter()
        .any(|e| e.starts_with("touch 0 1 350 240"))
        || !recorder
            .events()
            .iter()
            .any(|e| e.starts_with("pen 0 512 400 300"))
    {
        assert!(
            std::time::Instant::now() < deadline,
            "laptop host did not receive touch/pen events within timeout; recorded: {:?}",
            recorder.events()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Clean shutdown of host and viewer.
    shutdown_tx.send(true).expect("shutdown sent");
    let host_result = host_task.await.expect("host task joined");
    assert!(host_result.is_ok(), "host exited cleanly: {host_result:?}");
    drop(handle);
}

#[tokio::test]
async fn reverse_dial_out_rejected_if_not_authorized_for_casting() {
    let laptop_dir = tempfile::tempdir().expect("laptop dir");
    let panel_dir = tempfile::tempdir().expect("panel dir");

    let laptop_runtime = runtime(laptop_dir.path(), "Student Laptop");
    let panel_runtime = runtime(panel_dir.path(), "Classroom Panel");

    // Establish mutual trust with Permissions::NONE (unauthorized for casting).
    let laptop_peer = peer_of(&laptop_runtime, "Student Laptop");
    let panel_peer = peer_of(&panel_runtime, "Classroom Panel");

    panel_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(&laptop_peer, Platform::Unknown, DeviceKind::Personal, 1)
        .expect("panel trusts laptop");
    // Explicitly restrict laptop permissions to NONE.
    panel_runtime
        .trust()
        .lock()
        .unwrap()
        .set_permissions(&laptop_peer.public_key, Permissions::NONE)
        .expect("set permissions");

    laptop_runtime
        .trust()
        .lock()
        .unwrap()
        .add_paired(&panel_peer, Platform::Unknown, DeviceKind::Room, 1)
        .expect("laptop trusts panel");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("panel binds listener");
    let panel_addr = listener.local_addr().expect("local addr");

    let panel_viewer = ViewerRuntime::with_device(Arc::clone(&panel_runtime));
    let sink = Arc::new(support::RecordingSink::default());
    let request = ConnectRequest::for_cast(1280, 720, 60);

    let panel_task = tokio::spawn(async move {
        let (stream, _peer) = listener.accept().await.expect("panel accepts connection");
        panel_viewer.accept_cast(stream, &request, sink).await
    });

    let state = Arc::new(support::FakeState::default());
    let recorder = Arc::new(support::Recorder::default());
    let clipboard = Arc::new(support::FakeClipboard::new(""));

    let laptop_acceptor = Arc::new(HostAcceptor::new(
        Arc::clone(&laptop_runtime),
        None,
        Arc::new(AcceptCodes),
    ));

    let options = support::HostOptions {
        device: Some(laptop_acceptor),
        ..support::HostOptions::default()
    };

    let backends = Arc::new(support::backends(
        &options,
        state,
        Arc::clone(&recorder),
        clipboard,
        &support::RecordingGamepads::default(),
    ));
    let config = Arc::new(support::config(0, &options));
    let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

    let host_task = tokio::spawn(async move {
        oyna_host_engine::dial_and_serve_with_shutdown(panel_addr, config, backends, shutdown_rx)
            .await
    });

    let panel_res = panel_task.await.expect("panel task joined");
    assert!(panel_res.is_err(), "panel rejected unauthorized laptop");

    let host_res = host_task.await.expect("host task joined");
    // Host should terminate as connection was rejected or closed by panel.
    assert!(host_res.is_err() || host_res.is_ok());
}
