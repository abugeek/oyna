//! Automatic resume after a network blip (plan 18 part A, step 2).
//!
//! A session that drops retries by itself: 250 ms after the drop, then 500 ms,
//! 1 s and 2 s, and every 2 s after that, until it is back or 30 s have gone
//! by. Every wait is reported to the shell as [`ResumeProgress::Resuming`] and
//! a successful reconnect as [`ResumeProgress::Resumed`], so a shell can dim
//! the last frame and say "Reconnecting…" without polling anything.
//!
//! The caller's [`ConnectRequest`] and sink are kept, so a resume is the same
//! session as far as the shell is concerned: the handle stays valid, the
//! metrics and the audio negotiation carry over, and the shell only replaces
//! its last frame on the first keyframe of the new link (the resumer asks the
//! host for an IDR at once when the new link starts).
//!
//! # When it gives up
//!
//! - The budget (30 s by default) is spent: `on_closed` follows with the reason
//!   the link dropped (`Stalled`, `HostClosed` or `Disconnected`).
//! - A reconnect fails for a reason no retry can change: a refusal other than
//!   `busy` (an unsupported codec after the fallback ladder, a malformed
//!   request), a missing identity, or a protocol break. `on_closed` follows at
//!   once with the error's text in a `Disconnected` reason.
//! - The shell calls [`crate::SessionHandle::close`], or drops it: no
//!   `on_resume` and `on_closed(CloseReason::Closed)`.
//!
//! A first connect never resumes: [`ViewerRuntime::connect`] returns the same
//! typed error it always has.
//!
//! # Verification
//!
//! [`ResumePlan`] is tested with a fake clock (the exact offsets of the plan's
//! schedule, the 2 s cap and the 30 s budget), and
//! `crates/viewer/tests/resume.rs` drives the real engine through a relay that
//! is cut for one second and for longer than the budget.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::connect::{ConnectRequest, ViewerRuntime};
use crate::error::{Rejection, ViewerError};
use crate::session::SessionShared;
use crate::sink::{CloseReason, ResumeProgress};

/// The plan's first wait after a drop.
pub const FIRST_RESUME_DELAY: Duration = Duration::from_millis(250);
/// The plan's backoff ceiling.
pub const MAX_RESUME_DELAY: Duration = Duration::from_secs(2);
/// How long a session keeps trying before it gives up.
pub const RESUME_BUDGET: Duration = Duration::from_secs(30);
/// How long one resume attempt may take.
///
/// A blackholed network can complete the TCP handshake and then go silent, so
/// an attempt is bounded by what is left of the budget and by this, whichever
/// is smaller: a wedged attempt must not eat the whole window and leave the
/// shell waiting with no `Resuming` progress.
pub const RESUME_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(5);

/// How a session retries after a drop.
///
/// The values are plan 18's; a shell may shorten the budget for a test or a
/// very impatient surface, but the defaults are what ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumePolicy {
    /// Total time from the drop to the last attempt.
    pub budget: Duration,
    /// The first wait; every wait after it doubles.
    pub first_delay: Duration,
    /// The ceiling the doubling stops at.
    pub max_delay: Duration,
}

impl ResumePolicy {
    /// Plan 18: 250 ms → 0.5 → 1 → 2 s, capped at 2 s, for up to 30 s.
    pub const PLAN_18: Self = Self {
        budget: RESUME_BUDGET,
        first_delay: FIRST_RESUME_DELAY,
        max_delay: MAX_RESUME_DELAY,
    };
}

impl Default for ResumePolicy {
    fn default() -> Self {
        Self::PLAN_18
    }
}

/// The waits of one drop, computed from a start time and a budget.
///
/// [`ResumePlan::next_delay`] returns `None` as soon as the next wait would end
/// after the deadline, so the last attempt always starts inside the budget.
#[derive(Debug, Clone)]
pub struct ResumePlan {
    deadline: Instant,
    delay: Duration,
    max_delay: Duration,
}

impl ResumePlan {
    /// Plan 18's schedule starting at `now`.
    #[must_use]
    pub fn new(now: Instant, budget: Duration) -> Self {
        Self::with_delays(now, budget, FIRST_RESUME_DELAY, MAX_RESUME_DELAY)
    }

    /// A schedule with explicit waits, for a policy or a test.
    #[must_use]
    pub fn with_delays(
        now: Instant,
        budget: Duration,
        first_delay: Duration,
        max_delay: Duration,
    ) -> Self {
        Self {
            deadline: now + budget,
            delay: first_delay,
            max_delay,
        }
    }

    /// How much budget is left at `now`.
    #[must_use]
    pub fn remaining(&self, now: Instant) -> Duration {
        self.deadline.saturating_duration_since(now)
    }

    /// The wait before the next attempt, or `None` when the budget is spent.
    pub fn next_delay(&mut self, now: Instant) -> Option<Duration> {
        let next = now.checked_add(self.delay)?;
        if next > self.deadline {
            return None;
        }
        let delay = self.delay;
        self.delay = (delay * 2).min(self.max_delay);
        Some(delay)
    }
}

/// Starts the session's resumer.
pub(crate) fn spawn(
    shared: Arc<SessionShared>,
    runtime: ViewerRuntime,
    request: ConnectRequest,
    drops: mpsc::Receiver<CloseReason>,
) {
    tokio::spawn(run(shared, runtime, request, drops));
}

async fn run(
    shared: Arc<SessionShared>,
    runtime: ViewerRuntime,
    request: ConnectRequest,
    mut drops: mpsc::Receiver<CloseReason>,
) {
    let mut stop = shared.watch_stop();
    loop {
        let reason = tokio::select! {
            biased;
            _ = stop.changed() => return,
            received = drops.recv() => match received {
                Some(reason) => reason,
                None => return,
            },
        };
        if shared.is_closed() {
            return;
        }
        let dropped_at = Instant::now();
        let policy = runtime.resume_policy();
        let mut plan = ResumePlan::with_delays(
            dropped_at,
            policy.budget,
            policy.first_delay,
            policy.max_delay,
        );
        tracing::info!(%reason, "the link dropped; resuming");
        let mut attempt: u32 = 0;
        loop {
            let Some(delay) = plan.next_delay(Instant::now()) else {
                tracing::warn!(
                    attempts = attempt,
                    budget_ms = policy.budget.as_millis(),
                    "the resume budget is spent"
                );
                shared.finish(&reason);
                return;
            };
            attempt += 1;
            shared.sink().on_resume(&ResumeProgress::Resuming {
                attempt,
                delay_ms: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            });
            tokio::select! {
                biased;
                _ = stop.changed() => return,
                () = tokio::time::sleep(delay) => {}
            }
            // A blackholed network can accept a TCP connection and then say
            // nothing; bound the attempt so the budget stays honest.
            let attempt_budget = plan.remaining(Instant::now()).min(RESUME_ATTEMPT_TIMEOUT);
            let mut attempt_request = request.clone();
            let token = shared.take_resume_token();
            attempt_request.resume_token = token;
            let opened = tokio::select! {
                biased;
                _ = stop.changed() => return,
                opened = tokio::time::timeout(attempt_budget, runtime.open_session(&attempt_request)) => opened,
            };
            match opened {
                Ok(Ok(opened)) => {
                    if shared.is_closed() {
                        return;
                    }
                    crate::session::attach(&shared, opened, true);
                    // The new host session knows nothing about audio yet; the
                    // resumed streaming state re-sends the choice.
                    shared.audio().reset();
                    let downtime_ms =
                        u64::try_from(dropped_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                    tracing::info!(attempt, downtime_ms, "the session resumed");
                    shared
                        .sink()
                        .on_resume(&ResumeProgress::Resumed { downtime_ms });
                    break;
                }
                Err(_elapsed) => {
                    if let Some(tok) = token {
                        shared.save_resume_token(tok);
                    }
                    tracing::debug!(attempt, ?attempt_budget, "the resume attempt timed out");
                    while drops.try_recv().is_ok() {}
                }
                Ok(Err(error)) => {
                    if is_transient(&error) {
                        if let Some(tok) = token {
                            shared.save_resume_token(tok);
                        }
                    } else {
                        tracing::warn!(%error, attempt, "the resume was refused");
                        shared.finish(&CloseReason::Disconnected(format!(
                            "the session could not be resumed: {error}"
                        )));
                        return;
                    }
                    tracing::debug!(%error, attempt, "the resume attempt failed; retrying");
                    // A link's UDP task may have queued the same drop again.
                    while drops.try_recv().is_ok() {}
                }
            }
        }
    }
}

/// Whether another attempt could plausibly succeed.
///
/// A refusal that describes the request itself (an unsupported codec the
/// fallback ladder already walked, a malformed hello) or a missing identity is
/// not a network blip; anything transport-shaped is.
fn is_transient(error: &ViewerError) -> bool {
    match error {
        ViewerError::Connect { .. }
        | ViewerError::Timeout { .. }
        | ViewerError::Authentication { .. }
        | ViewerError::Handshake { .. } => true,
        // The host may still be releasing the old session's slot.
        ViewerError::Rejected { reason } => {
            matches!(reason, Rejection::Busy | Rejection::InUse { .. })
        }
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// The plan's schedule from the instant of the drop.
    fn offsets(policy: ResumePolicy) -> Vec<u64> {
        let start = Instant::now();
        let mut plan =
            ResumePlan::with_delays(start, policy.budget, policy.first_delay, policy.max_delay);
        let mut now = start;
        let mut offsets = Vec::new();
        while let Some(delay) = plan.next_delay(now) {
            now += delay;
            offsets.push(u64::try_from(now.duration_since(start).as_millis()).unwrap());
        }
        offsets
    }

    #[test]
    fn the_default_schedule_doubles_to_two_seconds_and_stops_at_thirty() {
        let offsets = offsets(ResumePolicy::PLAN_18);
        assert_eq!(
            &offsets[..4],
            &[250, 750, 1_750, 3_750],
            "250 ms, 500 ms, 1 s, 2 s from the drop"
        );
        // 3.75, 5.75, …, 29.75 s: every wait after the first four is 2 s.
        assert_eq!(offsets[4], 5_750);
        assert_eq!(offsets[5], 7_750);
        assert_eq!(*offsets.last().unwrap(), 29_750);
        assert_eq!(offsets.len(), 17);
        assert!(
            offsets.iter().all(|offset| *offset < 30_000),
            "no attempt starts after the budget: {offsets:?}"
        );
    }

    #[test]
    fn a_short_budget_spends_itself_and_ends() {
        let policy = ResumePolicy {
            budget: Duration::from_secs(1),
            ..ResumePolicy::PLAN_18
        };
        assert_eq!(offsets(policy), vec![250, 750]);
    }

    #[test]
    fn a_budget_shorter_than_the_first_wait_never_attempts() {
        let start = Instant::now();
        let mut plan = ResumePlan::new(start, Duration::from_millis(100));
        assert_eq!(plan.next_delay(start), None);
    }

    #[test]
    fn only_transport_failures_are_worth_retrying() {
        assert!(is_transient(&ViewerError::Timeout {
            address: "host:5901".to_owned()
        }));
        assert!(is_transient(&ViewerError::Rejected {
            reason: Rejection::Busy
        }));
        assert!(!is_transient(&ViewerError::Rejected {
            reason: Rejection::Unsupported
        }));
        assert!(!is_transient(&ViewerError::Rejected {
            reason: Rejection::BadRequest
        }));
        assert!(!is_transient(&ViewerError::NoIdentity {
            action: "a session"
        }));
    }
}
