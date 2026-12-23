//! Conservative bitrate and FEC-parity adaptation.
//!
//! The controller consumes receiver reports, not sender-side success. It
//! decreases on sustained loss, NACK pressure, RTT, arrival-gap tail, or a
//! decoder backlog (two severe reports in a row, or one with heavy loss), and
//! increases slowly only after several clean reports. Integer arithmetic is
//! deliberate: the decisions are not sensitive to fractional rates, and stable
//! thresholds are easier to reason about than floating-point EWMA state.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use thiserror::Error;

/// One receiver report, normally covering the last 100 ms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiverReport {
    /// Unique media packets received in the interval.
    pub received_packets: u32,
    /// Media packets the receiver asked to have retransmitted. Every OYN2
    /// client fills this when it sends a NACK, before the repair arrives, so
    /// it measures pre-repair loss, not frames the viewer lost.
    pub lost_packets: u32,
    /// NACK requests sent in the interval.
    pub nack_requests: u32,
    /// Packets reconstructed by Reed-Solomon rather than retransmission.
    pub fec_recovered_packets: u32,
    /// Round-trip time in milliseconds (one ping on current clients).
    pub rtt_ms: u32,
    /// p95 media-packet arrival gap in milliseconds.
    pub arrival_gap_p95_ms: u32,
    /// Decoder queue depth.
    pub decode_queue: u16,
    /// Playout queue depth.
    pub playout_queue: u16,
    /// One-way transit delay variation (gradient) across the report window in microseconds.
    pub delay_gradient_us: i32,
}

/// Resolution rungs relative to the negotiated video size. A 720p session
/// therefore steps 720p -> 540p -> 360p; a 1080p session steps 1080p -> 810p
/// -> 540p. Scaling before the encoder is much cheaper for a weak 2.4 GHz link
/// than lowering bitrate alone, because fewer pixels are captured, converted,
/// encoded, and transmitted.
const RESOLUTION_LEVELS: [u8; 3] = [100, 75, 50];
/// Sustained stress needed before dropping a rung. One bad report should only
/// move bitrate/parity; two in a row indicate a genuinely weak path.
const RESOLUTION_STRESS_REPORTS: u8 = 4;
/// Arrival-gap tail that counts as a stall, and the bound below which the same
/// report is called clean. One constant, so a report can never be both.
///
/// A healthy link shows a p95 gap of about one frame interval, because a frame
/// leaves as a burst: ~17 ms at 60 fps and ~33 ms at 30 fps. The old 20 ms
/// bound therefore fired on every report of a healthy 30 fps session, and since
/// two consecutive severe reports lower the bitrate, a 1080p30 session walked
/// down to 540p on a link that was losing 1 % of packets.
const ARRIVAL_GAP_STRESS_MS: u32 = 50;
/// Pre-repair loss that lowers the bitrate from a single report when the loss
/// volume is also large enough to rule out a lone small-window Wi-Fi A-MPDU
/// burst (for example 6-10 packets out of 60 at 1-2 Mbps, which FEC/NACK
/// repairs in one RTT). Above [`EXTREME_DECREASE_LOSS_PER_MILLE`], even a small
/// window decreases immediately; below it, a lone burst must repeat on the next
/// report before cutting bitrate.
const IMMEDIATE_DECREASE_LOSS_PER_MILLE: u32 = 100;
const IMMEDIATE_DECREASE_MIN_LOST_PACKETS: u32 = 16;
const EXTREME_DECREASE_LOSS_PER_MILLE: u32 = 200;
/// Frames in flight that still count as a healthy decoder. A 120 fps client
/// normally reports 6-8 queued frames while presenting at display cadence;
/// treating that as stress would lower resolution on capable hardware and
/// prevent bitrate recovery on every high-refresh session.
const DECODE_QUEUE_CLEAN_MAX: u16 = 8;
/// Decoder backlog that indicates the receiver cannot keep up. At 60 fps this
/// is 200 ms and at 120 fps 100 ms of undecoded media. Two consecutive reports
/// step the resolution ladder down; bitrate also falls on the second report.
const DECODE_QUEUE_STRESS_MIN: u16 = 12;
/// A report with fewer video packets than this is usually a static or nearly
/// static screen, not a congested link. Its arrival-gap tail is meaningless:
/// a static CQ screen can legitimately emit only a few packets per second.
/// Keep bitrate/loss adaptation, but do not step the resolution ladder on such
/// a report.
const MIN_MEDIA_PACKETS_FOR_RESOLUTION: u32 = 50;
/// Lower packet floor for clean bitrate recovery. At 1-2 Mbps HEVC, a 200 ms
/// report window often carries only 15-45 packets; gating bitrate recovery on
/// 50 packets trapped 1080p streams at the 1 Mbps floor indefinitely while
/// sparse static screens (~<=10 packets) still hold.
const MIN_MEDIA_PACKETS_FOR_BITRATE_RECOVERY: u32 = 12;
/// Below this bitrate, additive recovery (+300 kbps) ensures a 1-2 Mbps dip
/// climbs back to crisp quality in seconds instead of stalling at +50 kbps/step.
const FAST_RECOVERY_CEILING_BPS: u32 = 6_000_000;
const FAST_RECOVERY_MIN_STEP_BPS: u32 = 300_000;
/// Pings whose lowest RTT stands for the path's queueing delay. Clients report
/// their last unsmoothed ping; on Wi-Fi single pings reach 40-90 ms while the
/// radio dozes, at any bitrate. A queue the sender built keeps every ping high,
/// so the floor of a short window still sees it.
const RTT_WINDOW: usize = 4;
/// A report repeats the last ping until the next one returns: reports come
/// every 200 ms, Android pings once a second. An unchanged value younger than
/// this is that same ping, not new evidence. Counting it each time took one
/// 52 ms ping for twenty and walked 7.2 Mbps down to 1 Mbps in four seconds
/// (Mac to phone, 2026-12-22).
const RTT_REPEAT: Duration = Duration::from_secs(1);
/// Clean reports needed before climbing back one rung.
const RESOLUTION_RECOVERY_REPORTS: u8 = 5;
/// Minimum time between upward resolution changes.
const RESOLUTION_RECOVERY_INTERVAL: Duration = Duration::from_secs(3);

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

/// The first report input that made a report severe, in check order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbrTrigger {
    /// Delay gradient above the severe threshold (+15 ms queue buildup).
    DelayGradient,
    /// Post-repair loss above the severe threshold.
    Loss,
    /// NACK requests above the severe threshold.
    Nack,
    /// The lowest RTT of the last few pings above the severe threshold.
    Rtt,
    /// p95 arrival gap above the severe threshold.
    ArrivalGap,
    /// Decoder backlog above [DECODE_QUEUE_STRESS_MIN].
    DecodeQueue,
}

/// The controller's current recommendation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrDecision {
    /// Recommended target video bitrate.
    pub target_bitrate_bps: u32,
    /// Recommended Reed-Solomon parity shard count.
    pub fec_parity_shards: u8,
    /// Recommended encoder resolution as a percentage of the negotiated size
    /// (100, 75, or 50).
    pub resolution_percent: u8,
    /// Whether the bitrate, parity, or resolution changed.
    pub changed: bool,
    /// Reason for the decision.
    pub reason: AbrReason,
    /// Loss in parts per thousand for this report.
    pub loss_per_mille: u32,
    /// NACK requests in parts per thousand for this report.
    pub nack_per_mille: u32,
    /// Which input made this report severe, if any.
    pub trigger: Option<AbrTrigger>,
    /// Lowest RTT over the last few pings, the value the RTT checks use.
    pub rtt_floor_ms: u32,
}

/// Stateful bitrate and parity controller.
#[derive(Debug, Clone)]
pub struct AbrController {
    config: AbrConfig,
    target_bitrate_bps: u32,
    fec_parity_shards: u8,
    resolution_percent: u8,
    clean_reports: u8,
    previous_severe: bool,
    recent_rtt_ms: VecDeque<u32>,
    last_ping: Option<Instant>,
    stress_reports: u8,
    clean_resolution_reports: u8,
    last_change: Option<Instant>,
    last_resolution_change: Option<Instant>,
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
            resolution_percent: RESOLUTION_LEVELS[0],
            clean_reports: 0,
            previous_severe: false,
            recent_rtt_ms: VecDeque::with_capacity(RTT_WINDOW),
            last_ping: None,
            stress_reports: 0,
            clean_resolution_reports: 0,
            last_change: None,
            last_resolution_change: None,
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

    /// Current resolution recommendation as a percentage of the negotiated
    /// video size.
    #[must_use]
    pub const fn resolution_percent(&self) -> u8 {
        self.resolution_percent
    }

    /// Updates the upper bitrate ceiling the controller may ramp up to.
    pub fn set_max_bitrate(&mut self, max_bitrate_bps: u32) {
        let clamped = max_bitrate_bps.max(self.config.min_bitrate_bps);
        self.config.max_bitrate_bps = clamped;
        if self.target_bitrate_bps > clamped {
            self.target_bitrate_bps = clamped;
        }
    }

    /// Applies one receiver report.
    pub fn update(&mut self, report: ReceiverReport, now: Instant) -> AbrDecision {
        let total = u64::from(report.received_packets) + u64::from(report.lost_packets);
        let loss_per_mille = per_mille(report.lost_packets, total);
        let nack_per_mille = per_mille(report.nack_requests, total);
        let has_media = total >= u64::from(MIN_MEDIA_PACKETS_FOR_RESOLUTION);
        let has_recovery_media = total >= u64::from(MIN_MEDIA_PACKETS_FOR_BITRATE_RECOVERY);
        let new_ping = self.recent_rtt_ms.back() != Some(&report.rtt_ms)
            || self
                .last_ping
                .is_none_or(|last| now.saturating_duration_since(last) >= RTT_REPEAT);
        if new_ping {
            if self.recent_rtt_ms.len() == RTT_WINDOW {
                self.recent_rtt_ms.pop_front();
            }
            self.recent_rtt_ms.push_back(report.rtt_ms);
            self.last_ping = Some(now);
        }
        // Until the window fills there is no floor; the first pings of a
        // session are the least representative.
        let rtt_floor_ms = if self.recent_rtt_ms.len() == RTT_WINDOW {
            self.recent_rtt_ms.iter().copied().min().unwrap_or(0)
        } else {
            0
        };

        let trigger = if has_media && report.delay_gradient_us > 15_000 {
            Some(AbrTrigger::DelayGradient)
        } else if loss_per_mille > 80 {
            Some(AbrTrigger::Loss)
        } else if nack_per_mille > 150 {
            Some(AbrTrigger::Nack)
        } else if new_ping && rtt_floor_ms > 40 {
            Some(AbrTrigger::Rtt)
        } else if has_media && report.arrival_gap_p95_ms > ARRIVAL_GAP_STRESS_MS {
            Some(AbrTrigger::ArrivalGap)
        } else if has_media && report.decode_queue >= DECODE_QUEUE_STRESS_MIN {
            Some(AbrTrigger::DecodeQueue)
        } else {
            None
        };
        let severe = trigger.is_some();
        let immediate_loss = loss_per_mille >= EXTREME_DECREASE_LOSS_PER_MILLE
            || (loss_per_mille >= IMMEDIATE_DECREASE_LOSS_PER_MILLE
                && report.lost_packets >= IMMEDIATE_DECREASE_MIN_LOST_PACKETS);
        let decrease = severe
            && (self.previous_severe
                || immediate_loss
                || report.delay_gradient_us >= 25_000
                // Already a run of slow pings, so it needs no second report.
                || trigger == Some(AbrTrigger::Rtt));
        self.previous_severe = severe;
        // iPhone Wi-Fi pings sit at 15-25 ms while idle (radio power save), so
        // a 15 ms bound kept the controller from ever climbing back.
        // A healthy link at 30 fps still shows a p95 packet gap of about one
        // frame interval (~33 ms), because a frame is sent as a burst. The old
        // 12 ms bound could therefore never be met below 75 fps, "clean" was
        // never true, and once the controller had decreased it stayed down
        // (measured: 1.2 Mbps until the next session, 2026-11-01).
        let clean_link = loss_per_mille < 2
            && nack_per_mille < 5
            && report.rtt_ms < 30
            && report.arrival_gap_p95_ms < ARRIVAL_GAP_STRESS_MS
            && report.decode_queue <= DECODE_QUEUE_CLEAN_MAX
            && report.playout_queue <= 4
            && report.delay_gradient_us <= 5_000;
        let clean_bitrate = has_recovery_media && clean_link;
        let clean = has_media && clean_link;

        // Stress must stay clearly above the clean bound, or a 30 fps frame
        // cadence counts as both. 120 ms is several missed frames.
        // A clean LAN can lose a few percent of packets to Wi-Fi bursts and
        // still carry every frame after NACK/FEC repair. Resolution is the
        // visible quality knob, so only sustained, heavy pressure may touch it:
        // four consecutive reports at 8 % loss (or equivalent NACK/gap/queue
        // pressure) instead of two at 5 %.
        let stress = has_media
            && (report.delay_gradient_us > 30_000
                || loss_per_mille >= 80
                || nack_per_mille >= 200
                || (new_ping && rtt_floor_ms > 80)
                || report.arrival_gap_p95_ms > 200
                || report.decode_queue >= DECODE_QUEUE_STRESS_MIN);

        let previous_target = self.target_bitrate_bps;
        let previous_parity = self.fec_parity_shards;
        let previous_resolution = self.resolution_percent;

        if stress {
            self.stress_reports = self.stress_reports.saturating_add(1);
            self.clean_resolution_reports = 0;
            if self.stress_reports >= RESOLUTION_STRESS_REPORTS {
                self.resolution_percent = lower_resolution(self.resolution_percent);
                self.stress_reports = 0;
                if self.resolution_percent != previous_resolution {
                    self.last_resolution_change = Some(now);
                }
            }
        } else {
            self.stress_reports = self.stress_reports.saturating_sub(1);
            if clean {
                self.clean_resolution_reports = self.clean_resolution_reports.saturating_add(1);
            } else if severe {
                self.clean_resolution_reports = 0;
            }
        }

        let mut reason = if decrease {
            self.target_bitrate_bps = percentage(self.target_bitrate_bps, 90)
                .max(self.config.min_bitrate_bps)
                .min(self.config.max_bitrate_bps);
            self.fec_parity_shards = parity_for_loss(loss_per_mille, self.config.max_parity_shards);
            self.clean_reports = 0;
            self.last_change = Some(now);
            AbrReason::Decrease
        } else if clean_bitrate && self.clean_reports >= 3 {
            let interval_elapsed = self.last_change.is_none_or(|last| {
                now.saturating_duration_since(last) >= self.config.increase_interval
            });
            if interval_elapsed {
                let pct_next = percentage(self.target_bitrate_bps, 105);
                let stepped = if self.target_bitrate_bps < FAST_RECOVERY_CEILING_BPS {
                    pct_next.max(
                        self.target_bitrate_bps
                            .saturating_add(FAST_RECOVERY_MIN_STEP_BPS),
                    )
                } else {
                    pct_next
                };
                self.target_bitrate_bps = stepped
                    .max(self.config.min_bitrate_bps)
                    .min(self.config.max_bitrate_bps);
                self.fec_parity_shards = if loss_per_mille == 0 && nack_per_mille == 0 {
                    1.min(self.config.max_parity_shards)
                } else {
                    parity_for_loss(loss_per_mille, self.config.max_parity_shards)
                };
                self.clean_reports = 0;
                self.last_change = Some(now);
                AbrReason::Increase
            } else {
                self.clean_reports = self.clean_reports.saturating_add(1);
                AbrReason::Hold
            }
        } else {
            self.clean_reports = if clean_bitrate {
                self.clean_reports.saturating_add(1)
            } else {
                0
            };
            // Keep clean-LAN 1-shard parity sticky while loss stays zero so we
            // don't chatter back to 2 shards on Hold ticks between Increase steps.
            if loss_per_mille > 0 || self.fec_parity_shards != 1 {
                self.fec_parity_shards =
                    parity_for_loss(loss_per_mille, self.config.max_parity_shards);
            }
            AbrReason::Hold
        };

        // Recover resolution more slowly than bitrate: a short clean window is
        // not enough evidence that the 2.4 GHz path can carry the extra
        // pixels again. Climbing a rung forces a new IDR, so this must not
        // oscillate with the fast bitrate loop.
        if clean
            && self.resolution_percent < RESOLUTION_LEVELS[0]
            && self.clean_resolution_reports >= RESOLUTION_RECOVERY_REPORTS
            && self.last_resolution_change.is_none_or(|last| {
                now.saturating_duration_since(last) >= RESOLUTION_RECOVERY_INTERVAL
            })
        {
            self.resolution_percent = higher_resolution(self.resolution_percent);
            self.clean_resolution_reports = 0;
            self.last_resolution_change = Some(now);
            if reason == AbrReason::Hold {
                reason = AbrReason::Increase;
            }
        }

        AbrDecision {
            target_bitrate_bps: self.target_bitrate_bps,
            fec_parity_shards: self.fec_parity_shards,
            resolution_percent: self.resolution_percent,
            changed: previous_target != self.target_bitrate_bps
                || previous_parity != self.fec_parity_shards
                || previous_resolution != self.resolution_percent,
            reason,
            loss_per_mille,
            nack_per_mille,
            trigger,
            rtt_floor_ms,
        }
    }
}

fn lower_resolution(current: u8) -> u8 {
    RESOLUTION_LEVELS
        .iter()
        .copied()
        .find(|level| *level < current)
        .unwrap_or(current)
}

fn higher_resolution(current: u8) -> u8 {
    RESOLUTION_LEVELS
        .iter()
        .rev()
        .copied()
        .find(|level| *level > current)
        .unwrap_or(current)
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
            delay_gradient_us: 0,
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
        assert_eq!(decision.target_bitrate_bps, 36_000_000);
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
        assert_eq!(decision.target_bitrate_bps, 42_000_000);
    }

    #[test]
    fn resolution_ladder_steps_down_after_sustained_stress() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            lost_packets: 120,
            received_packets: 880,
            nack_requests: 40,
            rtt_ms: 30,
            arrival_gap_p95_ms: 45,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..3 {
            let held = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(held.resolution_percent, 100, "report {index}");
        }
        let fourth = controller.update(report, start + Duration::from_millis(300));
        assert_eq!(fourth.resolution_percent, 75);
        assert!(fourth.changed);
        for index in 4..7 {
            let held = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(held.resolution_percent, 75, "report {index}");
        }
        let eighth = controller.update(report, start + Duration::from_millis(700));
        assert_eq!(eighth.resolution_percent, 50);
    }

    #[test]
    fn decoder_backlog_lowers_resolution_after_four_reports() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            decode_queue: 14,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..3 {
            let held = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(held.trigger, Some(AbrTrigger::DecodeQueue));
            assert_eq!(held.resolution_percent, 100, "report {index}");
        }
        let fourth = controller.update(report, start + Duration::from_millis(300));
        assert_eq!(fourth.trigger, Some(AbrTrigger::DecodeQueue));
        assert_eq!(fourth.resolution_percent, 75);
        assert_eq!(fourth.reason, AbrReason::Decrease);
        assert!(fourth.changed);
    }

    #[test]
    fn normal_high_refresh_decoder_queue_still_recovers() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            decode_queue: 7,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..3 {
            let decision = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(decision.reason, AbrReason::Hold);
            assert_eq!(decision.resolution_percent, 100);
        }
        let decision = controller.update(report, start + Duration::from_millis(600));
        assert_eq!(decision.reason, AbrReason::Increase);
        assert_eq!(decision.target_bitrate_bps, 42_000_000);
    }

    #[test]
    fn idle_reports_do_not_step_resolution() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            received_packets: 0,
            lost_packets: 0,
            nack_requests: 0,
            arrival_gap_p95_ms: 300,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..4 {
            let decision = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(decision.resolution_percent, 100);
            assert_eq!(decision.reason, AbrReason::Hold);
        }
    }

    #[test]
    fn sparse_static_reports_hold_resolution_and_recovery() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            received_packets: 10,
            arrival_gap_p95_ms: 100,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..10 {
            let decision = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(decision.resolution_percent, 100);
            assert_eq!(decision.reason, AbrReason::Hold);
        }
    }

    #[test]
    fn arrival_gap_with_real_media_still_steps_down() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            received_packets: 1000,
            // Several missed frames: above the 200 ms stress bound.
            arrival_gap_p95_ms: 250,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..3 {
            let held = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(held.resolution_percent, 100, "report {index}");
        }
        let fourth = controller.update(report, start + Duration::from_millis(300));
        assert_eq!(fourth.resolution_percent, 75);
        assert_eq!(fourth.trigger, Some(AbrTrigger::ArrivalGap));
    }

    #[test]
    fn a_healthy_thirty_fps_gap_does_not_lower_the_bitrate() {
        // A frame leaves as a burst, so a healthy 30 fps link reports a p95
        // packet gap of about one frame interval (~33 ms). The old 20 ms bound
        // called that a stall on every report, and two consecutive severe
        // reports lower the bitrate, so a 1080p30 session walked down to 540p
        // while losing 1 % of packets (rig, 2026-11-08).
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            received_packets: 990,
            lost_packets: 10,
            arrival_gap_p95_ms: 33,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..10 {
            let decision = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(decision.trigger, None, "report {index}");
            assert_eq!(decision.target_bitrate_bps, 40_000_000, "report {index}");
            assert_eq!(decision.resolution_percent, 100, "report {index}");
        }
    }

    #[test]
    fn resolution_recovers_slowly_after_clean_reports() {
        let mut controller = AbrController::new(config()).unwrap();
        let stress = ReceiverReport {
            lost_packets: 120,
            received_packets: 880,
            nack_requests: 40,
            arrival_gap_p95_ms: 150,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..4 {
            controller.update(stress, start + Duration::from_millis(index * 100));
        }
        assert_eq!(controller.resolution_percent(), 75);

        for index in 0..4 {
            let decision = controller.update(
                clean_report(),
                start + Duration::from_millis(500 + index * 100),
            );
            assert_eq!(decision.resolution_percent, 75);
        }
        let recovered = controller.update(clean_report(), start + Duration::from_secs(4));
        assert_eq!(recovered.resolution_percent, 100);
        assert_eq!(recovered.reason, AbrReason::Increase);
    }

    /// A 1 s iPhone report on an idle Wi-Fi link: ~200 packets, ping ~20 ms.
    fn wifi_report() -> ReceiverReport {
        ReceiverReport {
            received_packets: 200,
            rtt_ms: 20,
            arrival_gap_p95_ms: 0,
            ..clean_report()
        }
    }

    #[test]
    fn one_slow_ping_does_not_lower_the_bitrate() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let spike = ReceiverReport {
            rtt_ms: 61,
            ..wifi_report()
        };
        for second in 0..3 {
            controller.update(wifi_report(), start + Duration::from_secs(second));
        }
        let held = controller.update(spike, start + Duration::from_secs(3));
        assert_eq!(held.reason, AbrReason::Hold);
        assert_eq!(held.trigger, None, "the 20 ms floor is not severe");
        assert_eq!(held.target_bitrate_bps, 40_000_000);

        let after = controller.update(wifi_report(), start + Duration::from_secs(4));
        assert_eq!(after.reason, AbrReason::Hold);
        assert_eq!(after.target_bitrate_bps, 40_000_000);
    }

    #[test]
    fn a_run_of_slow_pings_does_not_lower_the_bitrate() {
        // Static rig run 2: 71, 46 and 88 ms in a row, then 13 ms.
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        for (second, rtt_ms) in [20, 71, 46, 88, 13, 20].into_iter().enumerate() {
            let report = ReceiverReport {
                rtt_ms,
                ..wifi_report()
            };
            let decision = controller.update(report, start + Duration::from_secs(second as u64));
            assert_ne!(decision.reason, AbrReason::Decrease, "rtt {rtt_ms}");
        }
        assert_eq!(controller.target_bitrate_bps(), 40_000_000);
    }

    #[test]
    fn one_ping_repeated_in_many_reports_counts_once() {
        // Mac to phone, 2026-12-22: a report every 200 ms, a ping every second.
        let mut controller = AbrController::new(config()).unwrap();
        let mut now = Instant::now();
        let mut cuts = Vec::new();
        for rtt_ms in [20, 52, 71, 88, 61, 81, 20, 20] {
            for _ in 0..5 {
                let report = ReceiverReport {
                    rtt_ms,
                    ..wifi_report()
                };
                if controller.update(report, now).reason == AbrReason::Decrease {
                    cuts.push(rtt_ms);
                }
                now += Duration::from_millis(200);
            }
        }
        // Four slow pings in a row are a queue; each further one cuts once.
        assert_eq!(cuts, [61, 81]);
    }

    #[test]
    fn sustained_rtt_lowers_the_bitrate() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let slow = ReceiverReport {
            rtt_ms: 61,
            ..wifi_report()
        };
        let mut decisions =
            (0..4).map(|second| controller.update(slow, start + Duration::from_secs(second)));
        for _ in 0..3 {
            assert_eq!(decisions.next().unwrap().reason, AbrReason::Hold);
        }
        let fourth = decisions.next().unwrap();
        assert_eq!(fourth.reason, AbrReason::Decrease);
        assert_eq!(fourth.trigger, Some(AbrTrigger::Rtt));
        assert_eq!(fourth.rtt_floor_ms, 61);
        assert_eq!(fourth.target_bitrate_bps, 36_000_000);
    }

    #[test]
    fn one_repaired_loss_burst_does_not_lower_the_bitrate() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        // 10 NACKed packets in a 137-packet report (68 per mille) on the rig;
        // NACK repaired every one and the phone dropped no frame.
        let blip = ReceiverReport {
            received_packets: 137,
            lost_packets: 10,
            nack_requests: 3,
            ..wifi_report()
        };
        let held = controller.update(blip, start);
        assert_eq!(held.reason, AbrReason::Hold);
        assert_eq!(held.trigger, None, "6.8 % is repaired by NACK/FEC");
        assert_eq!(held.target_bitrate_bps, 40_000_000);
    }

    #[test]
    fn a_few_percent_loss_keeps_resolution_and_bitrate() {
        // The 5 GHz Wi-Fi case: 2.5 % pre-repair loss is repaired by NACK/FEC.
        // It must not drop the visible quality, or every drag looks soft.
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            received_packets: 975,
            lost_packets: 25,
            nack_requests: 10,
            ..clean_report()
        };
        let start = Instant::now();
        for index in 0..10 {
            let decision = controller.update(report, start + Duration::from_millis(index * 100));
            assert_eq!(decision.resolution_percent, 100, "report {index}");
            assert_eq!(decision.target_bitrate_bps, 40_000_000, "report {index}");
        }
    }

    #[test]
    fn heavy_loss_lowers_the_bitrate_at_once() {
        let mut controller = AbrController::new(config()).unwrap();
        let heavy = ReceiverReport {
            received_packets: 170,
            lost_packets: 30,
            ..wifi_report()
        };
        let decision = controller.update(heavy, Instant::now());
        assert_eq!(decision.reason, AbrReason::Decrease);
        assert_eq!(decision.trigger, Some(AbrTrigger::Loss));
    }

    #[test]
    fn isolated_wifi_blips_hold_the_bitrate_for_a_minute() {
        // The 60 s static run that lowered 8 Mbps to 1.57 Mbps in ten steps:
        // each severe report was alone, between ordinary ones.
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let blips = [
            (
                1,
                ReceiverReport {
                    received_packets: 313,
                    lost_packets: 7,
                    nack_requests: 1,
                    ..wifi_report()
                },
            ),
            (
                14,
                ReceiverReport {
                    rtt_ms: 61,
                    ..wifi_report()
                },
            ),
            (
                29,
                ReceiverReport {
                    rtt_ms: 58,
                    ..wifi_report()
                },
            ),
            (
                41,
                ReceiverReport {
                    received_packets: 137,
                    lost_packets: 10,
                    nack_requests: 3,
                    ..wifi_report()
                },
            ),
            (
                49,
                ReceiverReport {
                    rtt_ms: 53,
                    ..wifi_report()
                },
            ),
            (
                58,
                ReceiverReport {
                    received_packets: 322,
                    lost_packets: 13,
                    nack_requests: 3,
                    ..wifi_report()
                },
            ),
        ];
        for second in 0..60 {
            let report = blips
                .iter()
                .find(|(at, _)| *at == second)
                .map_or_else(wifi_report, |(_, report)| *report);
            let decision = controller.update(report, start + Duration::from_secs(second));
            assert_ne!(decision.reason, AbrReason::Decrease, "second {second}");
        }
        assert!(controller.target_bitrate_bps() >= 40_000_000);
    }

    #[test]
    fn recovers_at_wifi_ping_times() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let slow = ReceiverReport {
            rtt_ms: 61,
            ..wifi_report()
        };
        for second in 0..4 {
            controller.update(slow, start + Duration::from_secs(second));
        }
        assert_eq!(controller.target_bitrate_bps(), 36_000_000);
        for second in 4..12 {
            controller.update(wifi_report(), start + Duration::from_secs(second));
        }
        assert!(
            controller.target_bitrate_bps() > 36_000_000,
            "20 ms pings count as clean"
        );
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

    #[test]
    fn delay_gradient_triggers_severe_and_decreases_bitrate() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            delay_gradient_us: 20_000,
            ..clean_report()
        };
        let first = controller.update(report, Instant::now());
        assert_eq!(first.trigger, Some(AbrTrigger::DelayGradient));
        assert_eq!(first.reason, AbrReason::Hold);

        let second = controller.update(report, Instant::now() + Duration::from_millis(100));
        assert_eq!(second.trigger, Some(AbrTrigger::DelayGradient));
        assert_eq!(second.reason, AbrReason::Decrease);
        assert_eq!(second.target_bitrate_bps, 36_000_000);
    }

    #[test]
    fn rapid_delay_gradient_triggers_immediate_decrease() {
        let mut controller = AbrController::new(config()).unwrap();
        let report = ReceiverReport {
            delay_gradient_us: 26_000,
            ..clean_report()
        };
        let decision = controller.update(report, Instant::now());
        assert_eq!(decision.trigger, Some(AbrTrigger::DelayGradient));
        assert_eq!(decision.reason, AbrReason::Decrease);
        assert_eq!(decision.target_bitrate_bps, 36_000_000);
    }

    #[test]
    fn positive_delay_gradient_blocks_recovery() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let degrading = ReceiverReport {
            delay_gradient_us: 8_000,
            ..clean_report()
        };
        for index in 0..5 {
            let decision = controller.update(degrading, start + Duration::from_millis(index * 200));
            assert_eq!(decision.reason, AbrReason::Hold);
        }
        assert_eq!(controller.target_bitrate_bps(), 40_000_000);
    }

    #[test]
    fn stable_delay_gradient_allows_clean_recovery() {
        let mut controller = AbrController::new(config()).unwrap();
        let start = Instant::now();
        let stable = ReceiverReport {
            delay_gradient_us: 1_000,
            ..clean_report()
        };
        for index in 0..3 {
            let decision = controller.update(stable, start + Duration::from_millis(index * 100));
            assert_eq!(decision.reason, AbrReason::Hold);
        }
        let decision = controller.update(stable, start + Duration::from_millis(600));
        assert_eq!(decision.reason, AbrReason::Increase);
        assert_eq!(decision.target_bitrate_bps, 42_000_000);
    }

    #[test]
    fn small_window_wifi_burst_does_not_immediately_collapse_bitrate() {
        // Real 2.4 GHz rig capture: 62 received, 7 lost (101 per mille) in a
        // lone 200 ms report. FEC/NACK repairs a 7-packet burst in one RTT;
        // only two consecutive severe reports should cut bitrate.
        let mut controller = AbrController::new(
            AbrConfig::new(
                1_000_000,
                8_000_000,
                8_000_000,
                Duration::from_millis(250),
                4,
            )
            .unwrap(),
        )
        .unwrap();
        let start = Instant::now();
        let blip = ReceiverReport {
            received_packets: 62,
            lost_packets: 7,
            nack_requests: 2,
            rtt_ms: 21,
            arrival_gap_p95_ms: 25,
            ..clean_report()
        };
        let first = controller.update(blip, start);
        assert_eq!(first.trigger, Some(AbrTrigger::Loss));
        assert_eq!(first.reason, AbrReason::Hold);
        assert_eq!(first.target_bitrate_bps, 8_000_000);

        let second = controller.update(blip, start + Duration::from_millis(200));
        assert_eq!(second.reason, AbrReason::Decrease);
        assert_eq!(second.target_bitrate_bps, 7_200_000);
    }

    #[test]
    fn low_bitrate_stream_recovers_with_fewer_than_fifty_packets() {
        // At 1 Mbps HEVC, 200 ms windows carry ~20-40 packets. Bitrate must
        // recover briskly instead of staying trapped at the 1 Mbps floor.
        let mut controller = AbrController::new(
            AbrConfig::new(
                1_000_000,
                8_000_000,
                1_000_000,
                Duration::from_millis(250),
                4,
            )
            .unwrap(),
        )
        .unwrap();
        let start = Instant::now();
        let low_rate_clean = ReceiverReport {
            received_packets: 24,
            rtt_ms: 16,
            arrival_gap_p95_ms: 18,
            ..clean_report()
        };
        for index in 0..3 {
            let held =
                controller.update(low_rate_clean, start + Duration::from_millis(index * 200));
            assert_eq!(held.reason, AbrReason::Hold);
        }
        let raised = controller.update(low_rate_clean, start + Duration::from_millis(600));
        assert_eq!(raised.reason, AbrReason::Increase);
        assert_eq!(raised.target_bitrate_bps, 1_300_000);
    }
}
