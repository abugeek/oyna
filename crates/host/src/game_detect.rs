//! Host full-screen detection (Phase 3 plan 02 M5, decision P5).
//!
//! A game that takes the screen is the host's own reason to enter game mode, so
//! the session does not have to wait for a person to notice. The platform half
//! is one question — "is a full-screen game in front?" — and everything that
//! makes the answer usable lives here: the debounce, so a game that drops out of
//! full screen for a moment does not flap the session, and the trait the
//! platform implements.
//!
//! The debounce is deliberately asymmetric. Entering game mode is cheap and
//! reversible, so three seconds is enough to be sure; leaving it changes the
//! encoder, so ten seconds is the same window the shared rule table uses for its
//! own automatic leave.

use std::fmt;

/// How long a full-screen candidate must hold before it counts.
pub const ON_DEBOUNCE_MS: u64 = 3_000;
/// How long the absence must hold before it counts.
///
/// The same ten seconds [`oyna_protocol::AUTO_OFF_AFTER_MS`] uses, so a game
/// that flickers out of full screen and back does not leave game mode at all.
pub const OFF_DEBOUNCE_MS: u64 = oyna_protocol::AUTO_OFF_AFTER_MS;

/// The debounced full-screen state.
///
/// Feed it one sample per tick with the session's clock; it returns the new
/// state only when the debounce has elapsed, so a caller can act on every
/// `Some` and ignore every `None`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FullscreenDetector {
    /// When the candidate started disagreeing with [`Self::reported`].
    since: Option<u64>,
    /// What the detector last reported.
    reported: bool,
}

impl FullscreenDetector {
    /// A detector that reports no full-screen game.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            since: None,
            reported: false,
        }
    }

    /// What the detector last reported.
    #[must_use]
    pub const fn reported(&self) -> bool {
        self.reported
    }

    /// Feeds one sample. Returns the new state when it changed.
    ///
    /// `now_ms` is the session's clock, so the caller decides the tick rate; a
    /// caller that ticks more often than once a second gets the same answer.
    pub fn sample(&mut self, candidate: bool, now_ms: u64) -> Option<bool> {
        if candidate == self.reported {
            // The candidate agrees again: whatever was building is cancelled,
            // which is what stops a game that flickers from ever counting.
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now_ms);
        let wait = if candidate {
            ON_DEBOUNCE_MS
        } else {
            OFF_DEBOUNCE_MS
        };
        if now_ms.saturating_sub(since) < wait {
            return None;
        }
        self.since = None;
        self.reported = candidate;
        Some(candidate)
    }
}

/// The platform's answer to "is a full-screen game in front?".
///
/// One method, called once a second on the session's task, so an implementation
/// must be cheap and must not block. A platform that cannot tell returns
/// [`NoFullscreen`], which is also what a host without the `game` capability
/// uses: the source is then never consulted.
pub trait FullscreenSource: Send + Sync {
    /// Whether a full-screen game is in front right now.
    fn fullscreen(&self) -> bool;
}

impl fmt::Debug for dyn FullscreenSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FullscreenSource")
            .field("fullscreen", &self.fullscreen())
            .finish()
    }
}

/// A source that never reports a full-screen game.
///
/// The honest answer on a platform that cannot tell, and the default for a host
/// built without one.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoFullscreen;

impl FullscreenSource for NoFullscreen {
    fn fullscreen(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_candidate_has_to_hold_for_three_seconds() {
        let mut detector = FullscreenDetector::new();
        assert_eq!(detector.sample(true, 0), None);
        assert_eq!(detector.sample(true, 2_999), None, "one millisecond short");
        assert_eq!(detector.sample(true, 3_000), Some(true));
        assert!(detector.reported());
        // A repeat of the same answer changes nothing.
        assert_eq!(detector.sample(true, 4_000), None);
    }

    #[test]
    fn leaving_takes_ten_seconds() {
        let mut detector = FullscreenDetector::new();
        detector.sample(true, 0);
        assert_eq!(detector.sample(true, 3_000), Some(true));
        assert_eq!(detector.sample(false, 4_000), None);
        assert_eq!(
            detector.sample(false, 13_999),
            None,
            "one millisecond short"
        );
        assert_eq!(detector.sample(false, 14_000), Some(false));
        assert!(!detector.reported());
    }

    #[test]
    fn a_flicker_never_counts() {
        let mut detector = FullscreenDetector::new();
        // A game that drops out of full screen for two seconds and comes back
        // must not leave game mode: the clock restarts when it returns.
        detector.sample(true, 0);
        assert_eq!(detector.sample(true, 3_000), Some(true));
        assert_eq!(detector.sample(false, 4_000), None);
        assert_eq!(detector.sample(false, 6_000), None);
        assert_eq!(
            detector.sample(true, 7_000),
            None,
            "the clock was cancelled"
        );
        assert_eq!(detector.sample(false, 8_000), None, "and starts again");
        assert_eq!(detector.sample(false, 17_999), None);
        assert_eq!(detector.sample(false, 18_000), Some(false));
    }

    #[test]
    fn a_candidate_that_never_holds_is_never_reported() {
        let mut detector = FullscreenDetector::new();
        for now in (0..10_000).step_by(1_000) {
            assert_eq!(detector.sample(true, now), None);
            assert_eq!(detector.sample(false, now + 500), None);
        }
        assert!(!detector.reported());
    }

    #[test]
    fn a_clock_that_goes_backwards_does_not_fire() {
        let mut detector = FullscreenDetector::new();
        detector.sample(true, 5_000);
        // A resume restarts the session clock; the detector must not treat the
        // smaller value as a long wait.
        assert_eq!(detector.sample(true, 10), None);
        assert!(!detector.reported());
    }

    #[test]
    fn the_platform_without_a_source_never_reports() {
        let source = NoFullscreen;
        assert!(!source.fullscreen());
    }
}
