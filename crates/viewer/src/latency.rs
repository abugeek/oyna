//! Input-to-photon latency, measured without a camera (Phase 3 plan 14 M7).
//!
//! The host tags every captured frame with the highest input sequence it had
//! applied when the frame was captured. The viewer knows when it sent that
//! sequence, so the difference is the whole path the person feels: injection,
//! the game's own render up to the moment of capture, capture, encode, network,
//! decode and present.
//!
//! The game's render time is included only for the part that falls between
//! injection and capture. A game that renders a frame in 20 ms and is captured
//! 5 ms after the input was applied contributes 5 ms, not 20 — which is why the
//! label the shell shows says "input to picture", not "input to game response".
//!
//! Competitors show encoder and network statistics. None of them measures what
//! the player feels, because none of them can: it needs both ends.
//!
//! This type only accumulates; the send times live in the input queue, which
//! already tracks them for the redundancy window.

use std::collections::VecDeque;
use std::time::Duration;

/// How many samples the percentiles are computed over.
const WINDOW: usize = 120;

/// One measured input-to-photon latency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputToPhotonSample {
    /// The input sequence the frame was tagged with.
    pub seq: u32,
    /// Send to frame-ready.
    pub latency: Duration,
}

/// The rolling input-to-photon measurement for one session.
#[derive(Debug, Default)]
pub struct InputToPhoton {
    /// The most recent latencies, oldest first.
    window: VecDeque<Duration>,
    /// The most recent measurement, for the plain indicator.
    last: Option<InputToPhotonSample>,
}

impl InputToPhoton {
    #[must_use]
    pub fn new() -> Self {
        Self {
            window: VecDeque::with_capacity(WINDOW),
            last: None,
        }
    }

    /// Records one measurement and returns it.
    pub fn record(&mut self, seq: u32, latency: Duration) -> InputToPhotonSample {
        if self.window.len() >= WINDOW {
            self.window.pop_front();
        }
        self.window.push_back(latency);
        let sample = InputToPhotonSample { seq, latency };
        self.last = Some(sample);
        sample
    }

    /// The most recent measurement.
    #[must_use]
    pub const fn last(&self) -> Option<InputToPhotonSample> {
        self.last
    }

    /// How many measurements the percentiles are computed over.
    #[must_use]
    pub fn samples(&self) -> usize {
        self.window.len()
    }

    /// The median of the window.
    #[must_use]
    pub fn p50(&self) -> Option<Duration> {
        self.percentile(0.50)
    }

    /// The 95th percentile of the window.
    #[must_use]
    pub fn p95(&self) -> Option<Duration> {
        self.percentile(0.95)
    }

    /// Nearest-rank over the window: the smallest observed sample at or above
    /// `fraction`. A latency percentile should be a number that happened.
    fn percentile(&self, fraction: f64) -> Option<Duration> {
        if self.window.is_empty() {
            return None;
        }
        let mut sorted: Vec<Duration> = self.window.iter().copied().collect();
        sorted.sort_unstable();
        #[expect(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the window is at most 120 samples, so the rank is exact"
        )]
        let rank = ((fraction * sorted.len() as f64).ceil() as usize).saturating_sub(1);
        sorted.get(rank.min(sorted.len() - 1)).copied()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn millis(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    #[test]
    fn records_a_sample() {
        let mut meter = InputToPhoton::new();
        let sample = meter.record(7, millis(42));
        assert_eq!(sample.seq, 7);
        assert_eq!(sample.latency, millis(42));
        assert_eq!(meter.samples(), 1);
        assert_eq!(meter.last(), Some(sample));
    }

    #[test]
    fn percentiles_are_nearest_rank_over_the_window() {
        let mut meter = InputToPhoton::new();
        for value in 1..=100u64 {
            meter.record(value as u32, millis(value));
        }
        assert_eq!(meter.samples(), 100);
        assert_eq!(meter.p50(), Some(millis(50)));
        assert_eq!(meter.p95(), Some(millis(95)));
    }

    #[test]
    fn the_window_keeps_only_the_recent_samples() {
        let mut meter = InputToPhoton::new();
        for value in 1..=(WINDOW as u64 + 20) {
            meter.record(value as u32, millis(value));
        }
        assert_eq!(meter.samples(), WINDOW);
        // The first twenty have fallen out, so the window holds 21..140 and its
        // median is the 60th of those.
        assert_eq!(meter.p50(), Some(millis(80)));
    }

    #[test]
    fn an_empty_window_has_no_percentiles() {
        let meter = InputToPhoton::new();
        assert_eq!(meter.p50(), None);
        assert_eq!(meter.p95(), None);
        assert_eq!(meter.last(), None);
    }

    #[test]
    fn a_single_sample_is_its_own_percentile() {
        let mut meter = InputToPhoton::new();
        meter.record(1, millis(9));
        assert_eq!(meter.p50(), Some(millis(9)));
        assert_eq!(meter.p95(), Some(millis(9)));
    }
}
