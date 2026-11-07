//! Phase 3 plan 07 M6, auto-relative from the host's cursor state.
//!
//! The host is the only side that can see whether a game has taken the mouse, so
//! it reports the change and the viewer locks the pointer. These tests drive the
//! real `crates/host` engine through a pinned-TLS session.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;

use oyna_pairing::HostIdentity;
use oyna_viewer::{Auth, ConnectRequest, MediaTransport, SessionSink, ViewerRuntime};

/// Connects to a pinned-code host that has a cursor source, and waits for the
/// capabilities document.
async fn connect(
    cursor: Arc<support::FakeCursor>,
) -> (
    tempfile::TempDir,
    support::Host,
    Arc<support::RecordingSink>,
    oyna_viewer::SessionHandle,
) {
    let directory = tempfile::tempdir().expect("identity dir");
    let identity_path = directory.path().join("pairing.key");
    let identity = HostIdentity::load_or_create(&identity_path).expect("host identity");
    let key = identity.pairing_key().clone();
    drop(identity);
    let host = support::start_host(support::HostOptions {
        pinned_code: Some(identity_path.to_string_lossy().into_owned()),
        cursor: Some(cursor),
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
    (directory, host, sink, handle)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_that_takes_the_mouse_reaches_the_viewer() {
    let cursor = Arc::new(support::FakeCursor::default());
    let (_directory, _host, sink, handle) = connect(Arc::clone(&cursor)).await;

    assert!(!handle.cursor_captured(), "nothing has taken the mouse yet");

    // The game takes it: hidden and confined.
    cursor.set(false, true);
    sink.wait_for("the game taking the mouse", |seen| {
        seen.cursor_captured == [true]
    })
    .await;
    assert!(handle.cursor_captured());

    // And gives it back.
    cursor.set(true, false);
    sink.wait_for("the game giving the mouse back", |seen| {
        seen.cursor_captured == [true, false]
    })
    .await;
    assert!(!handle.cursor_captured());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_cursor_that_is_not_confined_is_not_reported() {
    let cursor = Arc::new(support::FakeCursor::default());
    let (_directory, _host, sink, handle) = connect(Arc::clone(&cursor)).await;

    // A full-screen video hides the cursor without taking the mouse.
    cursor.set(false, false);
    // A window edge confines it without hiding it.
    cursor.set(true, true);
    // Neither is a change from "not captured", so nothing is reported.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    assert!(
        sink.snapshot().cursor_captured.is_empty(),
        "a host that has not changed its mind says nothing"
    );
    assert!(!handle.cursor_captured());
}
