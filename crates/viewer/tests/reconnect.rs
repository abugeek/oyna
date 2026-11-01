//! What a shell can do after the link drops.
//!
//! Plan 18 gives the viewer an automatic resume (see `tests/resume.rs`), so a
//! cut link is no longer an `on_closed`: the handle stays open and the session
//! comes back on a new link by itself. What this file pins is the shell's other
//! path — asking to close, hearing exactly one `on_closed(Closed)`, and opening
//! a fresh session with the same runtime (which holds no per-session state).

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_viewer::{CloseReason, ConnectRequest, ResumeProgress, SessionSink, ViewerRuntime};

#[tokio::test]
async fn a_closed_session_is_closed_once_and_the_runtime_reconnects() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", relay.port);

    let first = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&first) as Arc<dyn SessionSink>)
        .await
        .expect("the first session opens");
    first
        .wait_for("frames before the close", |seen| seen.video.len() >= 3)
        .await;

    // A cut link is a resume now, not a close. Without the block the next
    // retry at 250 ms gets through, so the session never ends.
    relay.cut();
    let resuming = first
        .wait_for_within("the resume", Duration::from_secs(10), |seen| {
            seen.resume
                .iter()
                .any(|progress| matches!(progress, ResumeProgress::Resumed { .. }))
        })
        .await;
    assert!(
        resuming.closed.is_none(),
        "a recovered blip does not close the session"
    );
    assert!(!handle.is_closed());

    // The shell ends it deliberately: one on_closed(Closed), and no resume.
    handle.close();
    let closed = first.snapshot().closed.expect("a close reason");
    assert_eq!(closed, CloseReason::Closed);
    assert!(closed.is_clean());
    assert!(handle.is_closed());

    let deadline = Instant::now() + Duration::from_secs(5);
    while !handle.is_closed() {
        assert!(Instant::now() < deadline, "the handle never saw the end");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    drop(handle);

    // The same runtime and the same request open a fresh session.
    let second = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&second) as Arc<dyn SessionSink>)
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
    assert!(collected.resume.is_empty(), "a new session starts fresh");

    handle.close();
    host.stop().await;
}
