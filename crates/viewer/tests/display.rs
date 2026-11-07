//! Phase 3 plan 08 M1, the viewer's `display` capability.
//!
//! The host is the only side that cannot see the screen showing the session, so
//! the viewer tells it. These tests drive the real `crates/host` engine through
//! a pinned-TLS session, so what is asserted is what the host would do.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;

use oyna_pairing::HostIdentity;
use oyna_protocol::DisplayCapability;
use oyna_viewer::{Auth, ConnectRequest, MediaTransport, SessionSink, ViewerRuntime};

/// Connects to a pinned-code host and waits for the capabilities document.
async fn connect() -> (tempfile::TempDir, support::Host, oyna_viewer::SessionHandle) {
    let directory = tempfile::tempdir().expect("identity dir");
    let identity_path = directory.path().join("pairing.key");
    let identity = HostIdentity::load_or_create(&identity_path).expect("host identity");
    let key = identity.pairing_key().clone();
    drop(identity);
    let host = support::start_host(support::HostOptions {
        pinned_code: Some(identity_path.to_string_lossy().into_owned()),
        ..support::HostOptions::default()
    })
    .await;

    let mut request = ConnectRequest::new("127.0.0.1", host.port);
    request.auth = Auth::Pinned(key);
    request.media = MediaTransport::Udp;
    request.width = 640;
    request.height = 360;
    request.fps = 30;

    let sink = Arc::new(support::RecordingSink::default());
    let handle = ViewerRuntime::new()
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("session");
    sink.wait_for("capabilities", |seen| seen.features.is_some())
        .await;
    (directory, host, handle)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_viewer_can_tell_the_host_what_its_screen_can_do() {
    let (_directory, _host, handle) = connect().await;

    assert!(
        handle.report_display(DisplayCapability::fixed(60)),
        "the host accepts the capability"
    );
    assert!(
        handle.report_display(DisplayCapability::variable(120, 48)),
        "and a second one, when the window moves to another screen"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capability_that_names_no_rate_is_not_sent() {
    let (_directory, _host, handle) = connect().await;

    assert!(
        !handle.report_display(DisplayCapability::fixed(0)),
        "a viewer that does not know its screen sends nothing rather than a zero"
    );
}
