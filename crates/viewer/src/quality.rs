//! When the viewer asks the host for a lower or higher bitrate.
//!
//! Network loss, NACK pressure and RTT are the host's ABR to manage: it sees
//! them in the receiver reports and reconfigures its own encoder, which also
//! sends a fresh IDR. If a viewer reacted to the same loss a second controller
//! would lower the bitrate twice for one event.
//!
//! What the host cannot see is the viewer's decoder and its thermal state, so
//! that alone is what this controller reacts to, exactly as `QualityController`
//! in `apple-client-core` does. It returns a new bitrate only when it changes,
//! and the caller sends it as control 2.

/// A hysteresis controller around a decoder that is falling behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityController {
    current: u32,
    ceiling: u32,
    bad_samples: u8,
    good_samples: u8,
}

/// How much a step down takes off the current bitrate.
const STEP_DOWN_NUMERATOR: u32 = 3;
const STEP_DOWN_DENOMINATOR: u32 = 4;
/// Consecutive slow frames before stepping down.
const BAD_SAMPLES: u8 = 3;
/// Consecutive healthy frames before stepping up.
const GOOD_SAMPLES: u8 = 10;

impl QualityController {
    /// Starts at `bitrate_kbps`, the rate the session was opened with.
    #[must_use]
    pub fn new(bitrate_kbps: u32) -> Self {
        let ceiling = bitrate_kbps.max(1_000);
        Self {
            current: ceiling,
            ceiling,
            bad_samples: 0,
            good_samples: 0,
        }
    }

    /// The bitrate the host is currently asked for.
    #[must_use]
    pub const fn current_kbps(&self) -> u32 {
        self.current
    }

    /// The rate this controller may climb back to.
    #[must_use]
    pub const fn ceiling_kbps(&self) -> u32 {
        self.ceiling
    }

    /// Feed one decoded frame's timing. Returns the new bitrate when it changed.
    ///
    /// `constrained` is the platform's low-power or thermal signal. A frame
    /// counts as slow when decoding it took longer than the frame interval.
    #[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
    pub fn update(&mut self, decode_ms: f64, fps: u16, constrained: bool) -> Option<u32> {
        let frame_ms = 1_000.0 / f64::from(fps.max(1));
        let overloaded = constrained || decode_ms > frame_ms;
        if overloaded {
            self.bad_samples = self.bad_samples.saturating_add(1);
            self.good_samples = 0;
        } else {
            self.good_samples = self.good_samples.saturating_add(1);
            self.bad_samples = 0;
        }

        if self.bad_samples >= BAD_SAMPLES {
            self.bad_samples = 0;
            let next = (self.current * STEP_DOWN_NUMERATOR / STEP_DOWN_DENOMINATOR).max(1_000);
            if next != self.current {
                self.current = next;
                return Some(next);
            }
        } else if self.good_samples >= GOOD_SAMPLES {
            self.good_samples = 0;
            // Climb in tenths, but at least half a megabit per step.
            let next = self
                .ceiling
                .min(self.current + (self.current / 10).max(500));
            if next != self.current {
                self.current = next;
                return Some(next);
            }
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn three_slow_frames_step_down_and_ten_good_ones_climb_back() {
        let mut quality = QualityController::new(8_000);
        assert_eq!(quality.current_kbps(), 8_000);
        assert_eq!(quality.update(40.0, 60, false), None);
        assert_eq!(quality.update(40.0, 60, false), None);
        assert_eq!(quality.update(40.0, 60, false), Some(6_000));
        assert_eq!(quality.current_kbps(), 6_000);

        for _ in 0..9 {
            assert_eq!(quality.update(1.0, 60, false), None);
        }
        assert_eq!(quality.update(1.0, 60, false), Some(6_600));
        assert_eq!(quality.ceiling_kbps(), 8_000);
    }

    #[test]
    fn a_thermal_signal_steps_down_without_a_slow_frame() {
        let mut quality = QualityController::new(4_000);
        for _ in 0..3 {
            quality.update(1.0, 30, true);
        }
        assert_eq!(quality.current_kbps(), 3_000);
    }

    #[test]
    fn it_never_goes_below_the_one_megabit_floor_the_hosts_accept() {
        let mut quality = QualityController::new(1_200);
        for _ in 0..30 {
            quality.update(100.0, 30, true);
        }
        assert_eq!(quality.current_kbps(), 1_000);
    }
}
