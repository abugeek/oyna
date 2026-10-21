//! Conservative bitrate and FEC-parity adaptation.
//!
//! The controller consumes receiver reports, not sender-side success. It
//! decreases quickly on measured loss, NACK pressure, RTT, or arrival-gap tail,
//! and increases slowly only after several clean reports. Integer arithmetic is
//! deliberate: the decisions are not sensitive to fractional rates, and stable
//! thresholds are easier to reason about than floating-point EWMA state.

use std::time::{Duration, Instant};

use thiserror::Error;

/// One receiver report, normally covering the last 100 ms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiverReport {
    /// Unique media packets received in the interval.
    pub received_packets: u32,
    /// Media packets still missing after FEC and NACK.
    pub lost_packets: u32,
    /// NACK requests sent in the interval.
    pub nack_requests: u32,
    /// Packets reconstructed by Reed-Solomon rather than retransmission.
    pub fec_recovered_packets: u32,
    /// Smoothed round-trip time in milliseconds.
    pub rtt_ms: u32,
    /// p95 media-packet arrival gap in milliseconds.
    pub arrival_gap_p95_ms: u32,
    /// Decoder queue depth.
    pub decode_queue: u16,
    /// Playout queue depth.
    pub playout_queue: u16,
}

/// Controller limits and cadence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrConfig {
    /// Lower bound for the target video bitrate.
    pub min_bitrate_bps: u32,
    /// Upper bound for the target video bitrate.
    pub max_bitrate_bps: u32,
    /// Starting target bitrate.
    pub initial_bitrate_bps: u32,
    /// Minimum time between upward changes.
    pub increase_interval: Duration,
    /// Maximum FEC parity shards to recommend.
    pub max_parity_shards: u8,
}

impl AbrConfig {
    /// Creates and validates a controller configuration.
    ///
    /// # Errors
    ///
    /// Returns an error when the bounds are zero or not ordered, or when the
    /// parity cap is below two.
    pub fn new(
        min_bitrate_bps: u32,
        max_bitrate_bps: u32,
        initial_bitrate_bps: u32,
        increase_interval: Duration,
        max_parity_shards: u8,
    ) -> Result<Self, AbrError> {
        if min_bitrate_bps == 0 {
            return Err(AbrError::InvalidConfig("minimum bitrate is zero"));
        }
        if max_bitrate_bps < min_bitrate_bps {
            return Err(AbrError::InvalidConfig("maximum bitrate is below minimum"));
        }
        if !(min_bitrate_bps..=max_bitrate_bps).contains(&initial_bitrate_bps) {
            return Err(AbrError::InvalidConfig(
                "initial bitrate is outside the bounds",
            ));
        }
        if max_parity_shards < 2 {
            return Err(AbrError::InvalidConfig("parity cap must be at least two"));
        }
        Ok(Self {
            min_bitrate_bps,
            max_bitrate_bps,
            initial_bitrate_bps,
            increase_interval,
            max_parity_shards,
        })
    }
}

/// Why the controller changed or held the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrReason {
    /// No change was warranted.
    Hold,
    /// Loss, NACK pressure, RTT, or arrival-gap tail forced a decrease.
    Decrease,
    /// Several clean reports allowed a small increase.
    Increase,
}

/// The controller's current recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrDecision {
    /// Recommended target video bitrate.
    pub target_bitrate_bps: u32,
    /// Recommended Reed-Solomon parity shard count.
    pub fec_parity_shards: u8,
    /// Whether the bitrate or parity changed.
    pub changed: bool,
    /// Reason for the decision.
    pub reason: AbrReason,
    /// Loss in parts per thousand for this report.
    pub loss_per_mille: u32,
    /// NACK requests in parts per thousand for this report.
    pub nack_per_mille: u32,
}

/// Stateful bitrate and parity controller.
#[derive(Debug, Clone)]
pub struct AbrController {
    config: AbrConfig,
    target_bitrate_bps: u32,
    fec_parity_shards: u8,
    clean_reports: u8,
    last_change: Option<Instant>,
}

impl AbrController {
    /// Creates a controller at the configured initial bitrate.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid configuration.
    pub fn new(config: AbrConfig) -> Result<Self, AbrError> {
        Ok(Self {
            config,
            target_bitrate_bps: config.initial_bitrate_bps,
            fec_parity_shards: 2,
            clean_reports: 0,
            last_change: None,
        })
    }

    /// Current target bitrate.
    #[must_use]
    pub const fn target_bitrate_bps(&self) -> u32 {
        self.target_bitrate_bps
    }

    /// Current parity recommendation.
    #[must_use]
    pub const fn fec_parity_shards(&self) -> u8 {
        self.fec_parity_shards
    }

    /// Applies one receiver report.
    pub fn update(&mut self, report: ReceiverReport, now: Instant) -> AbrDecision {
        let total = u64::from(report.received_packets) + u64::from(report.lost_packets);
        let loss_per_mille = per_mille(report.lost_packets, total);
        let nack_per_mille = per_mille(report.nack_requests, total);

        let severe = loss_per_mille > 20
            || nack_per_mille > 50
            || report.rtt_ms > 40
            || report.arrival_gap_p95_ms > 20;
        let clean = loss_per_mille < 2
            && nack_per_mille < 5
            && report.rtt_ms < 15
            && report.arrival_gap_p95_ms < 12
            && report.decode_queue <= 2
            && report.playout_queue <= 4;

        let previous_target = self.target_bitrate_bps;
        let previous_parity = self.fec_parity_shards;

        let reason = if severe {
            self.target_bitrate_bps = percentage(self.target_bitrate_bps, 85)
                .max(self.config.min_bitrate_bps)
                .min(self.config.max_bitrate_bps);
            self.fec_parity_shards = parity_for_loss(loss_per_mille, self.config.max_parity_shards);
            self.clean_reports = 0;
            self.last_change = Some(now);
            AbrReason::Decrease
        } else if clean && self.clean_reports >= 3 {
            let interval_elapsed = self.last_change.is_none_or(|last| {
                now.saturating_duration_since(last) >= self.config.increase_interval
            });
            if interval_elapsed {
                self.target_bitrate_bps = percentage(self.target_bitrate_bps, 103)
                    .max(self.config.min_bitrate_bps)
                    .min(self.config.max_bitrate_bps);
                self.fec_parity_shards =
                    parity_for_loss(loss_per_mille, self.config.max_parity_shards);
                self.clean_reports = 0;
                self.last_change = Some(now);
                AbrReason::Increase
            } else {
                self.clean_reports = self.clean_reports.saturating_add(1);
                AbrReason::Hold
            }
        } else {
            self.clean_reports = if clean {
                self.clean_reports.saturating_add(1)
            } else {
                0
            };
            self.fec_parity_shards = parity_for_loss(loss_per_mille, self.config.max_parity_shards);
            AbrReason::Hold
        };

        AbrDecision {
            target_bitrate_bps: self.target_bitrate_bps,
            fec_parity_shards: self.fec_parity_shards,
            changed: previous_target != self.target_bitrate_bps
                || previous_parity != self.fec_parity_shards,
            reason,
            loss_per_mille,
            nack_per_mille,
        }
    }
}

fn per_mille(part: u32, total: u64) -> u32 {
    (u64::from(part) * 1_000)
        .checked_div(total)
        .map_or(0, |value| u32::try_from(value).unwrap_or(u32::MAX))
}

fn percentage(value: u32, percent: u64) -> u32 {
    let scaled = u64::from(value) * percent / 100;
    u32::try_from(scaled).unwrap_or(u32::MAX)
}

fn parity_for_loss(loss_per_mille: u32, max_parity: u8) -> u8 {
    // Two parity shards already cover 20% of a 10-shard group. Raising parity
    // for single-digit per-mille loss made the feedback loop chatter between
    // 2 and 3 shards without improving recovery, so only sustained loss does.
    let desired = if loss_per_mille >= 100 {
        4
    } else if loss_per_mille >= 50 {
        3
    } else {
        2
    };
    desired.min(max_parity)
}

/// ABR configuration errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum AbrError {
    #[error("invalid ABR configuration: {0}")]
    InvalidConfig(&'static str),
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn config() -> AbrConfig {
        AbrConfig::new(
            8_000_000,
            80_000_000,
            40_000_000,
            Duration::from_millis(500),
            4,
        )
        .unwrap()
    }

    fn clean_report() -> ReceiverReport {
        ReceiverReport {
            received_packets: 1000,
            lost_packets: 0,
            nack_requests: 0,
            fec_recovered_packets: 0,
            rtt_ms: 8,
            arrival_gap_p95_ms: 7,
            decode_queue: 1,
            playout_queue: 3,
        }
    }

    #[test]
    fn decreases_fast_and_raises_parity_on_loss() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            lost_packets: 120,
            received_packets: 880,
            nack_requests: 40,
            rtt_ms: 30,
            arrival_gap_p95_ms: 30,
            ..clean_report()
        };
        let decision = controller.update(report, Instant::now());
        assert_eq!(decision.reason, AbrReason::Decrease);
        assert_eq!(decision.target_bitrate_bps, 34_000_000);
        assert_eq!(decision.fec_parity_shards, 4);
        assert!(decision.changed);
    }

    #[test]
    fn increases_only_after_four_clean_reports_and_interval() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        for index in 0..3 {
            let decision =
                controller.update(clean_report(), start + Duration::from_millis(index * 100));
            assert_eq!(decision.reason, AbrReason::Hold);
        }
        let decision = controller.update(clean_report(), start + Duration::from_millis(600));
        assert_eq!(decision.reason, AbrReason::Increase);
        assert_eq!(decision.target_bitrate_bps, 41_200_000);
    }

    #[test]
    fn clamps_to_bounds() {
        let mut controller = AbrController::new(
            AbrConfig::new(
                8_000_000,
                40_000_000,
                39_000_000,
                Duration::from_millis(1),
                3,
            )
            .unwrap(),
        )
        .unwrap();
        let start = Instant::now();
        for index in 0..3 {
            controller.update(clean_report(), start + Duration::from_millis(index));
        }
        let decision = controller.update(clean_report(), start + Duration::from_millis(10));
        assert_eq!(decision.target_bitrate_bps, 40_000_000);
    }

    #[test]
    fn rejects_bad_config() {
        assert!(AbrConfig::new(0, 10, 1, Duration::ZERO, 2).is_err());
        assert!(AbrConfig::new(10, 5, 7, Duration::ZERO, 2).is_err());
        assert!(AbrConfig::new(10, 20, 5, Duration::ZERO, 2).is_err());
        assert!(AbrConfig::new(10, 20, 15, Duration::ZERO, 1).is_err());
    }
}
