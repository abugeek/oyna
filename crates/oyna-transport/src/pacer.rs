//! Microburst pacing for UDP video.
//!
//! A full frame must not be serialized at 1.0x bitrate: that fills the access
//! point queue for an entire frame interval and adds avoidable jitter. This
//! token bucket sends a bounded microburst at 1.5x the negotiated bitrate,
//! then waits. The burst cap is the important safety valve on Wi-Fi.

use std::time::{Duration, Instant};

use thiserror::Error;

/// Pacing parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PacerConfig {
    /// Negotiated video bitrate in bits per second.
    pub target_bitrate_bps: u32,
    /// Multiplier over the negotiated bitrate. Production default: 1.5.
    pub multiplier: f64,
    /// Maximum bytes released in one burst before the bucket refills.
    pub max_burst_bytes: u32,
}

impl PacerConfig {
    /// Creates and validates a pacing configuration.
    ///
    /// # Errors
    ///
    /// Returns an error for a zero bitrate, a multiplier outside `1.0..=8.0`,
    /// or a zero burst size.
    pub fn new(
        target_bitrate_bps: u32,
        multiplier: f64,
        max_burst_bytes: u32,
    ) -> Result<Self, PacerError> {
        if target_bitrate_bps == 0 {
            return Err(PacerError::InvalidConfig("bitrate is zero"));
        }
        if !(1.0..=8.0).contains(&multiplier) || !multiplier.is_finite() {
            return Err(PacerError::InvalidConfig(
                "multiplier must be finite and in 1.0..=8.0",
            ));
        }
        if max_burst_bytes == 0 {
            return Err(PacerError::InvalidConfig("burst size is zero"));
        }
        Ok(Self {
            target_bitrate_bps,
            multiplier,
            max_burst_bytes,
        })
    }
}

/// A token bucket that returns how long the caller should wait before sending.
#[derive(Debug)]
pub struct Pacer {
    rate_bytes_per_sec: f64,
    capacity: f64,
    tokens: f64,
    last: Option<Instant>,
}

impl Pacer {
    /// Creates a pacer. The bucket starts full so the first microburst is
    /// immediate.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid configuration.
    pub fn new(config: PacerConfig) -> Result<Self, PacerError> {
        let rate_bytes_per_sec = (f64::from(config.target_bitrate_bps) * config.multiplier) / 8.0;
        if !rate_bytes_per_sec.is_finite() || rate_bytes_per_sec <= 0.0 {
            return Err(PacerError::InvalidConfig("rate is not finite"));
        }
        Ok(Self {
            rate_bytes_per_sec,
            capacity: f64::from(config.max_burst_bytes),
            tokens: f64::from(config.max_burst_bytes),
            last: None,
        })
    }

    /// Returns the effective burst rate in bytes per second.
    #[must_use]
    pub fn rate_bytes_per_sec(&self) -> f64 {
        self.rate_bytes_per_sec
    }

    /// Schedules `bytes` at `now` and returns the delay before transmission.
    ///
    /// The returned duration is relative to `now`. A caller sending a batch
    /// should pass `now + previous_delay` for each subsequent datagram.
    pub fn schedule(&mut self, now: Instant, bytes: u32) -> Duration {
        if bytes == 0 {
            return Duration::ZERO;
        }

        let reference = if let Some(last) = self.last {
            last
        } else {
            self.last = Some(now);
            now
        };
        let elapsed = now.saturating_duration_since(reference).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.rate_bytes_per_sec).min(self.capacity);
        self.last = Some(now);

        let needed = f64::from(bytes);
        if self.tokens >= needed {
            self.tokens -= needed;
            return Duration::ZERO;
        }

        let wait_secs = (needed - self.tokens) / self.rate_bytes_per_sec;
        let wait = Duration::from_secs_f64(wait_secs);
        self.tokens = 0.0;
        // Advance `last` to the scheduled departure time so the packet sent at
        // `now + wait` actually consumes the tokens accumulated during `wait`
        // rather than letting the next packet fire back-to-back at 2x rate.
        self.last = Some(now + wait);
        wait
    }
}

/// Pacing configuration errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PacerError {
    #[error("invalid pacer configuration: {0}")]
    InvalidConfig(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: Duration, expected_ms: f64) {
        let actual_ms = actual.as_secs_f64() * 1000.0;
        assert!(
            (actual_ms - expected_ms).abs() < 0.05,
            "expected {expected_ms} ms, got {actual_ms} ms"
        );
    }

    #[test]
    fn allows_one_burst_then_paces() {
        let config = PacerConfig::new(8_000_000, 2.75, 2400).unwrap();
        let mut pacer = Pacer::new(config).unwrap();
        let now = Instant::now();

        assert_eq!(pacer.schedule(now, 1200), Duration::ZERO);
        assert_eq!(pacer.schedule(now, 1200), Duration::ZERO);
        // 2.75x of 8 Mbps is 2.75 MB/s; 1200 bytes takes ~0.436 ms.
        approx(pacer.schedule(now, 1200), 0.436);
    }

    #[test]
    fn burst_cap_limits_the_initial_release() {
        let config = PacerConfig::new(8_000_000, 2.75, 1200).unwrap();
        let mut pacer = Pacer::new(config).unwrap();
        let now = Instant::now();

        assert_eq!(pacer.schedule(now, 1200), Duration::ZERO);
        approx(pacer.schedule(now, 1200), 0.436);
    }

    #[test]
    fn refills_after_waiting() {
        let config = PacerConfig::new(8_000_000, 2.75, 1200).unwrap();
        let mut pacer = Pacer::new(config).unwrap();
        let now = Instant::now();
        assert_eq!(pacer.schedule(now, 1200), Duration::ZERO);
        let wait = pacer.schedule(now, 1200);
        approx(wait, 0.436);
        // At `now + wait`, the second packet just consumed the tokens refilled
        // during `wait`, so a third packet must wait another full interval
        // rather than bursting back-to-back at 2x rate.
        let next_wait = pacer.schedule(now + wait, 1200);
        approx(next_wait, 0.436);
        // After waiting a full additional interval beyond the scheduled send,
        // the bucket has refilled and releases immediately.
        assert_eq!(
            pacer.schedule(now + wait + next_wait + wait, 1200),
            Duration::ZERO
        );
    }

    #[test]
    fn rejects_bad_config() {
        assert!(PacerConfig::new(0, 2.75, 1200).is_err());
        assert!(PacerConfig::new(1_000_000, 0.5, 1200).is_err());
        assert!(PacerConfig::new(1_000_000, 2.75, 0).is_err());
        assert!(PacerConfig::new(1_000_000, f64::NAN, 1200).is_err());
    }
}
