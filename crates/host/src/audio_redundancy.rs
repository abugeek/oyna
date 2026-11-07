//! Adaptive audio redundancy.
//!
//! Each 20 ms Opus frame travels in its own datagram, and `ThreadedSender` can
//! repeat up to three previous frames in every datagram. Repeats cost
//! bandwidth (about one extra frame of audio per repeat) and only matter when
//! the link drops packets, so the receiver reports decide the count: raise it
//! at once when loss appears, lower it one step after the link has been calm
//! for a while. The configured value is a floor the tuner never goes under.

use std::cmp::Ordering;

/// Most previous frames one datagram can repeat.
pub const MAX_REDUNDANCY: u8 = 3;

/// Reports with fewer packets than this say too little to act on.
const MIN_SAMPLE_PACKETS: u32 = 20;

/// Consecutive calm reports before the count drops one step.
const CALM_REPORTS_BEFORE_STEP_DOWN: u32 = 8;

/// Loss, in percent of packets, at which each redundancy level is wanted.
const LEVEL_THRESHOLDS_PCT: [f64; MAX_REDUNDANCY as usize] = [0.5, 2.0, 5.0];

/// Picks the audio redundancy from receiver reports.
#[derive(Debug, Clone)]
pub struct AudioRedundancyTuner {
    floor: u8,
    current: u8,
    calm_reports: u32,
}

impl AudioRedundancyTuner {
    /// `floor` is the operator-configured redundancy (clamped to the maximum).
    pub fn new(floor: u8) -> Self {
        let floor = floor.min(MAX_REDUNDANCY);
        Self {
            floor,
            current: floor,
            calm_reports: 0,
        }
    }

    /// The count currently in force.
    pub fn current(&self) -> u8 {
        self.current
    }

    /// Feeds one receiver report. Returns the new count when it changed.
    pub fn update(&mut self, received_packets: u32, lost_packets: u32) -> Option<u8> {
        let total = received_packets.saturating_add(lost_packets);
        if total < MIN_SAMPLE_PACKETS {
            return None;
        }
        let loss_pct = f64::from(lost_packets) / f64::from(total) * 100.0;
        let wanted = Self::wanted(loss_pct).max(self.floor);
        let before = self.current;
        match wanted.cmp(&self.current) {
            Ordering::Greater => {
                self.current = wanted;
                self.calm_reports = 0;
            }
            Ordering::Less => {
                // Step down only after a run of reports that all want less.
                self.calm_reports += 1;
                if self.calm_reports >= CALM_REPORTS_BEFORE_STEP_DOWN {
                    self.current -= 1;
                    self.calm_reports = 0;
                }
            }
            Ordering::Equal => self.calm_reports = 0,
        }
        (self.current != before).then_some(self.current)
    }

    fn wanted(loss_pct: f64) -> u8 {
        let mut level = 0;
        for (index, threshold) in LEVEL_THRESHOLDS_PCT.iter().enumerate() {
            if loss_pct >= *threshold {
                level = u8::try_from(index + 1).unwrap_or(MAX_REDUNDANCY);
            }
        }
        level
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clean_link_keeps_the_configured_floor() {
        let mut tuner = AudioRedundancyTuner::new(0);
        for _ in 0..20 {
            assert_eq!(tuner.update(1_000, 0), None);
        }
        assert_eq!(tuner.current(), 0);
    }

    #[test]
    fn loss_raises_the_count_at_once_by_severity() {
        let mut tuner = AudioRedundancyTuner::new(0);
        assert_eq!(tuner.update(995, 5), Some(1));
        assert_eq!(tuner.update(975, 25), Some(2));
        assert_eq!(tuner.update(900, 100), Some(3));
        assert_eq!(tuner.update(0, 1_000), None, "already at the maximum");
    }

    #[test]
    fn the_count_steps_down_one_level_after_calm_reports() {
        let mut tuner = AudioRedundancyTuner::new(0);
        assert_eq!(tuner.update(900, 100), Some(3));
        for _ in 0..(CALM_REPORTS_BEFORE_STEP_DOWN - 1) {
            assert_eq!(tuner.update(1_000, 0), None);
        }
        assert_eq!(tuner.update(1_000, 0), Some(2));
        for _ in 0..(CALM_REPORTS_BEFORE_STEP_DOWN - 1) {
            assert_eq!(tuner.update(1_000, 0), None);
        }
        assert_eq!(tuner.update(1_000, 0), Some(1));
    }

    #[test]
    fn a_lossy_report_restarts_the_calm_count() {
        let mut tuner = AudioRedundancyTuner::new(0);
        assert_eq!(tuner.update(975, 25), Some(2));
        for _ in 0..(CALM_REPORTS_BEFORE_STEP_DOWN - 1) {
            tuner.update(1_000, 0);
        }
        assert_eq!(tuner.update(975, 25), None, "loss still wants 2");
        for _ in 0..(CALM_REPORTS_BEFORE_STEP_DOWN - 1) {
            assert_eq!(tuner.update(1_000, 0), None);
        }
        assert_eq!(tuner.update(1_000, 0), Some(1));
    }

    #[test]
    fn the_configured_value_is_never_undercut() {
        let mut tuner = AudioRedundancyTuner::new(2);
        for _ in 0..30 {
            assert_eq!(tuner.update(1_000, 0), None);
        }
        assert_eq!(tuner.current(), 2);
        assert_eq!(tuner.update(800, 200), Some(3));
    }

    #[test]
    fn tiny_samples_are_ignored() {
        let mut tuner = AudioRedundancyTuner::new(0);
        assert_eq!(tuner.update(5, 5), None);
        assert_eq!(tuner.current(), 0);
    }
}
