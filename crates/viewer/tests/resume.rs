//! Fast resume after a network blip (plan 18 part A).
//!
//! A session that drops must come back by itself: the viewer notices 500 ms of
//! silence (or a broken socket) as a drop, retries 250 ms later and then with a
//! doubling wait capped at 2 s for up to 30 s, and reports typed progress to
//! the sink. These tests drive the real `crates/host` engine through a relay on
//! loopback that is cut for one second and for longer than the budget.
//!
//! A resume is the *same* session from the shell's side: the handle stays open,
//! the sink is the same, and the first frame of the new link is a keyframe (the
//! viewer asks for an IDR at once), which is what lets a shell keep its last
//! frame across the gap.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

mod support;

use std::sync::Arc;
use std::time::Duration;

use oyna_viewer::{
    CloseReason, ConnectRequest, ResumePolicy, ResumeProgress, SessionSink, ViewerError,
    ViewerRuntime,
};

/// The `(attempt, delay_ms)` pairs a sink has seen, in order.
fn resuming(seen: &support::Collected) -> Vec<(u32, u64)> {
    seen.resume
        .iter()
        .filter_map(|progress| match progress {
            ResumeProgress::Resuming { attempt, delay_ms } => Some((*attempt, *delay_ms)),
            ResumeProgress::Resumed { .. } => None,
        })
        .collect()
}

/// The last `Resumed`, if any.
fn resumed(seen: &support::Collected) -> Option<u64> {
    seen.resume
        .iter()
        .rev()
        .find_map(|progress| match progress {
            ResumeProgress::Resumed { downtime_ms } => Some(*downtime_ms),
            ResumeProgress::Resuming { .. } => None,
        })
}

/// A relay cut for one second comes back without the shell doing anything.
#[tokio::test]
async fn a_one_second_outage_resumes_by_itself() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", relay.port);
    let sink = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("the first session opens");
    let before = sink
        .wait_for("frames before the drop", |seen| seen.video.len() >= 3)
        .await;

    // The network disappears for a second: live connections are cut and new
    // ones are accepted and dropped, which is what a Wi-Fi hop looks like.
    relay.cut_and_block();
    let during = sink
        .wait_for("the first retry to be scheduled", |seen| {
            !seen.resume.is_empty()
        })
        .await;
    assert_eq!(
        resuming(&during).first().copied(),
        Some((1, 250)),
        "the first wait is plan 18's 250 ms"
    );
    assert!(
        during.closed.is_none(),
        "a blip must not look like the end of the session"
    );
    assert!(!handle.is_closed(), "the handle survives the drop");
    tokio::time::sleep(Duration::from_secs(1)).await;
    relay.unblock();

    let resumed_seen = sink
        .wait_for_within("the resume", Duration::from_secs(15), |seen| {
            resumed(seen).is_some()
        })
        .await;
    let downtime = resumed(&resumed_seen).expect("a resume was reported");
    let attempts = resuming(&resumed_seen);
    assert_eq!(
        attempts,
        vec![(1, 250), (2, 500), (3, 1000)],
        "the outage was 1 s, so the third attempt is the first that gets through"
    );
    assert!(
        (1_000..15_000).contains(&downtime),
        "downtime should cover the outage, not the retry count: {downtime} ms"
    );
    assert!(
        resumed_seen.closed.is_none(),
        "a resumed session is not closed"
    );
    assert!(!handle.is_closed());

    // Frames arrive again on the new link, and the first one is a keyframe:
    // the shell may keep its last frame until then.
    let after = sink
        .wait_for("frames after the resume", |seen| {
            seen.video.len() >= before.video.len() + 3
        })
        .await;
    let first = after
        .video
        .get(before.video.len())
        .expect("a frame after the gap");
    assert!(
        first.keyframe,
        "the first frame of the resumed link is an IDR, not a delta frame"
    );
    assert!(
        after.video[before.video.len()..]
            .iter()
            .any(|frame| frame.keyframe),
        "the resumed link carries a keyframe the decoder can start on"
    );

    handle.close();
    host.stop().await;
}

/// An outage longer than the 30 s budget gives up with the drop's typed reason
/// and does not panic. This test deliberately runs the real budget.
#[tokio::test]
async fn an_outage_longer_than_the_budget_gives_up() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", relay.port);
    let sink = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("the first session opens");
    sink.wait_for("frames before the drop", |seen| seen.video.len() >= 3)
        .await;

    relay.cut_and_block();
    let collected = sink
        .wait_for_within(
            "the resume budget to run out",
            Duration::from_secs(45),
            |seen| seen.closed.is_some(),
        )
        .await;
    let reason = collected.closed.clone().expect("a close reason");
    assert!(
        reason.is_resumable(),
        "the reason names the drop, not a protocol error: {reason:?}"
    );
    assert!(
        matches!(
            reason,
            CloseReason::Stalled | CloseReason::HostClosed | CloseReason::Disconnected(_)
        ),
        "typed drop reason: {reason:?}"
    );
    assert!(handle.is_closed());

    let attempts = resuming(&collected);
    assert_eq!(
        attempts
            .iter()
            .map(|(attempt, _)| *attempt)
            .collect::<Vec<_>>(),
        (1..=17).collect::<Vec<_>>(),
        "the plan's 17 attempts inside 30 s"
    );
    assert_eq!(
        attempts
            .iter()
            .take(4)
            .map(|(_, delay)| *delay)
            .collect::<Vec<_>>(),
        vec![250, 500, 1000, 2000]
    );
    assert!(
        attempts.iter().skip(4).all(|(_, delay)| *delay == 2000),
        "the backoff is capped at 2 s: {attempts:?}"
    );
    assert!(
        resumed(&collected).is_none(),
        "a blocked relay never resumes"
    );
    assert!(
        collected.video.len() < 200,
        "no frames arrived while the relay refused connections"
    );

    host.stop().await;
}

/// A socket that stays open but stops carrying packets is a drop after 500 ms.
///
/// This is the case a read timeout cannot catch: the relay keeps the TCP
/// connection alive (a Wi-Fi hop, a NAT rebinding, a sleeping access point), so
/// no I/O error ever arrives and only silence says the link is gone.
#[tokio::test]
async fn a_silent_link_is_a_drop_after_the_stall_window() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", relay.port);
    let sink = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("the first session opens");
    sink.wait_for("frames before the freeze", |seen| seen.video.len() >= 3)
        .await;
    let frames = sink.snapshot().video.len();

    // Nothing is forwarded from now on, and no socket is closed.
    let froze = std::time::Instant::now();
    relay.freeze();
    let during = sink
        .wait_for_within("the stall watchdog", Duration::from_secs(5), |seen| {
            !seen.resume.is_empty()
        })
        .await;
    let detected = froze.elapsed();
    assert!(
        detected >= Duration::from_millis(1400),
        "detection waited for the 1.5 s stall window, not an I/O error: {detected:?}"
    );
    assert!(
        detected < Duration::from_secs(4),
        "detection must not wait much longer than the stall window: {detected:?}"
    );
    assert_eq!(
        resuming(&during).first().copied(),
        Some((1, 250)),
        "the 1.5 s window is followed by plan 18's first retry"
    );
    assert_eq!(
        during.video.len(),
        frames,
        "a frozen link delivers nothing, so no frame can have arrived"
    );
    assert!(during.closed.is_none() && !handle.is_closed());

    relay.thaw();
    let resumed_seen = sink
        .wait_for_within(
            "the resume after the thaw",
            Duration::from_secs(10),
            |seen| resumed(seen).is_some(),
        )
        .await;
    assert!(resumed(&resumed_seen).is_some());
    assert!(resumed_seen.closed.is_none());

    handle.close();
    host.stop().await;
}

/// Silence that outlasts the budget closes the session with
/// `CloseReason::Stalled` — the socket was never closed, so nothing else could
/// have produced that reason. The budget is shortened through `ResumePolicy`
/// only to keep the test fast; the schedule is the same shape.
#[tokio::test]
async fn stalled_reaches_the_shell_when_the_silence_outlasts_the_budget() {
    let host = support::start_host(support::HostOptions::default()).await;
    let relay = support::Relay::start(host.port).await;
    let runtime = ViewerRuntime::new().with_resume_policy(ResumePolicy {
        budget: Duration::from_millis(1_200),
        ..ResumePolicy::PLAN_18
    });
    let request = ConnectRequest::new("127.0.0.1", relay.port);
    let sink = Arc::new(support::RecordingSink::default());
    let handle = runtime
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("the first session opens");
    sink.wait_for("frames before the freeze", |seen| seen.video.len() >= 3)
        .await;

    relay.freeze();
    let collected = sink
        .wait_for_within("the budget to run out", Duration::from_secs(10), |seen| {
            seen.closed.is_some()
        })
        .await;
    assert_eq!(
        collected.closed,
        Some(CloseReason::Stalled),
        "the watchdog's reason reaches the shell unchanged"
    );
    assert!(handle.is_closed());
    assert_eq!(
        resuming(&collected),
        vec![(1, 250)],
        "one attempt, bounded by what is left of the shortened budget"
    );
    assert!(resumed(&collected).is_none());

    host.stop().await;
}

/// A first connect that fails is not retried: it returns the normal typed
/// error and the sink hears nothing.
#[tokio::test]
async fn a_first_connect_failure_does_not_resume() {
    // A port nothing listens on.
    let port = support::free_port();
    let runtime = ViewerRuntime::new();
    let request = ConnectRequest::new("127.0.0.1", port);
    let sink = Arc::new(support::RecordingSink::default());
    let result = runtime
        .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await;
    assert!(
        matches!(result, Err(ViewerError::Connect { .. })),
        "a refused first connect is a normal error"
    );

    // Longer than the first retry would have taken; nothing may be scheduled.
    tokio::time::sleep(Duration::from_millis(750)).await;
    let seen = sink.snapshot();
    assert!(
        seen.resume.is_empty(),
        "no resume after a failed first connect"
    );
    assert!(seen.closed.is_none());
    assert_eq!(seen.video.len(), 0);
    assert!(seen.info.is_none());
}
