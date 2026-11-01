//! Reconnecting after the link drops.
//!
//! The crate deliberately has no automatic reconnect (plan 18 owns TLS
//! resumption and a resume token), so the contract is: the shell hears one
//! `on_closed` with the reason, and calling `connect` again works because the
//! runtime holds no per-session state. This test cuts a relay in the middle of
//! a running session — the host keeps running, the viewer sees a dead socket,
//! and a second connect through the same relay produces frames again.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_viewer::{CloseReason, ConnectRequest, ViewerRuntime};

#[tokio::test]
async fn a_viewer_reconnects_after_the_link_drops() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", relay.port);

    let first = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(
            &request,
            Arc::clone(&first) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the first session opens");
    first
        .wait_for("frames before the drop", |seen| seen.video.len() >= 3)
        .await;

    // The network disappears between the viewer and the host.
    relay.cut();
    let collected = first
        .wait_for("the drop", |seen| seen.closed.is_some())
        .await;
    let reason = collected.closed.expect("close reason");
    assert!(
        matches!(
            reason,
            CloseReason::HostClosed | CloseReason::Disconnected(_)
        ),
        "a cut link is an end of stream, not a protocol error: {reason:?}"
    );
    assert!(reason.is_clean() || reason.detail().is_some());

    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.is_closed() {
        assert!(Instant::now() < deadline, "the handle never saw the end");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(handle);

    // The same runtime, the same request, a fresh session.
    let second = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(
            &request,
            Arc::clone(&second) as Arc<dyn oyna_viewer::SessionSink>,
        )
        .await
        .expect("the viewer reconnects");
    let collected = second
        .wait_for("a keyframe after reconnecting", |seen| {
            seen.video.iter().any(|frame| frame.keyframe)
        })
        .await;
    assert!(
        !collected.video.is_empty(),
        "frames flow again after the reconnect"
    );

    handle.close();
    host.stop().await;
}
