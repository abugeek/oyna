//! NACK policy for FEC-first reassembly.
//!
//! A missing shard must not trigger an immediate NACK: Wi-Fi AMPDU block-ack
//! retransmissions can reorder packets by 0.5-1.5 ms. The reassembler waits a
//! short reorder or tail grace period, lets Reed-Solomon heal what it can, and
//! only asks for enough data shards to reach `K`.

use std::time::Duration;

/// `fec_group_id` value that asks for every data shard of a frame.
///
/// A small inter-frame is often only a few datagrams sent back-to-back, so a
/// single Wi-Fi aggregate loss can remove all of them. The receiver then has
/// no group state to name, only a frame-id gap. Senders that predate this
/// marker look up a group that does not exist and send nothing, so the request
/// is wire-compatible in both directions.
pub const WHOLE_FRAME_GROUP: u16 = u16::MAX;

/// Placeholder index carried by a whole-frame NACK (the wire format requires
/// at least one index).
pub const WHOLE_FRAME_INDEX: u8 = u8::MAX;

/// A request for missing data shards in one FEC group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NackRequest {
    /// Frame that needs the shards.
    pub frame_id: u32,
    /// Presentation timestamp of that frame.
    pub pts_us: u32,
    /// FEC group within the frame.
    pub fec_group_id: u16,
    /// Data-shard indices to retransmit. The list is bounded by the deficit.
    pub indices: Vec<u8>,
}

impl NackRequest {
    /// Builds a request for every data shard of `frame_id`.
    #[must_use]
    pub fn whole_frame(frame_id: u32, pts_us: u32) -> Self {
        Self {
            frame_id,
            pts_us,
            fec_group_id: WHOLE_FRAME_GROUP,
            indices: vec![WHOLE_FRAME_INDEX],
        }
    }

    /// Whether this request asks for the whole frame.
    #[must_use]
    pub fn is_whole_frame(&self) -> bool {
        self.fec_group_id == WHOLE_FRAME_GROUP
    }
}

/// The frame interval at or below which a repair must fit inside one frame:
/// 120 fps, or 8.33 ms.
pub const HIGH_REFRESH_INTERVAL: Duration = Duration::from_micros(8_400);

/// Timing and retry bounds for NACK generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NackPolicy {
    /// Grace period when more shards are missing than parity can cover.
    pub reorder_grace: Duration,
    /// Grace period for a short tail group.
    pub tail_grace: Duration,
    /// Minimum spacing between NACKs for one group.
    pub min_interval: Duration,
    /// Maximum number of NACKs for one group.
    pub max_requests: u8,
}

impl Default for NackPolicy {
    fn default() -> Self {
        Self {
            reorder_grace: Duration::from_micros(1_500),
            tail_grace: Duration::from_micros(1_500),
            min_interval: Duration::from_millis(2),
            max_requests: 2,
        }
    }
}

impl NackPolicy {
    /// Policy for a measured round-trip time on a lossy wireless link.
    ///
    /// Detection stays fast (a few milliseconds covers AMPDU reordering), but a
    /// retry waits for the previous request to have had a chance to come back:
    /// re-asking every 2 ms on a 20 ms path only multiplies duplicates. Four
    /// attempts fit inside the mobile reorder grace.
    #[must_use]
    pub fn adaptive(rtt: Option<Duration>) -> Self {
        let rtt = rtt.unwrap_or(Duration::from_millis(20));
        let retry = (rtt * 3 / 2 + Duration::from_millis(4))
            .clamp(Duration::from_millis(12), Duration::from_millis(80));
        Self {
            reorder_grace: Duration::from_millis(4),
            tail_grace: Duration::from_millis(7),
            min_interval: retry,
            max_requests: 4,
        }
    }

    /// Shortens the whole retry window to one frame interval at high refresh.
    ///
    /// At 120 fps a frame is on screen for 8.3 ms. A repair that arrives after
    /// the frame's slot is useless, so the window — the reorder grace plus
    /// every retry — is capped at one frame interval and the retry budget
    /// shrinks to fit. Below 120 fps the policy is returned unchanged: a 60 fps
    /// frame is on screen twice as long, and the tuned four-attempt budget is
    /// what keeps a Wi-Fi burst from costing a frame.
    #[must_use]
    pub fn within_frame(mut self, frame_interval: Option<Duration>) -> Self {
        let Some(frame) = frame_interval else {
            return self;
        };
        if frame.is_zero() || frame > HIGH_REFRESH_INTERVAL {
            return self;
        }
        // Detection has to leave room for at least one request.
        let grace = self.reorder_grace.min(frame / 4);
        self.reorder_grace = grace;
        self.tail_grace = self.tail_grace.min(grace);
        let mut requests = self.max_requests;
        while requests > 1 && grace + self.min_interval * u32::from(requests - 1) > frame {
            requests -= 1;
        }
        self.max_requests = requests;
        self
    }

    /// Creates a policy and rejects a zero retry budget.
    ///
    /// # Errors
    ///
    /// Returns an error when `max_requests` is zero.
    pub fn new(
        reorder_grace: Duration,
        tail_grace: Duration,
        min_interval: Duration,
        max_requests: u8,
    ) -> Result<Self, NackPolicyError> {
        if max_requests == 0 {
            return Err(NackPolicyError::ZeroRetryBudget);
        }
        Ok(Self {
            reorder_grace,
            tail_grace,
            min_interval,
            max_requests,
        })
    }
}

/// NACK policy configuration errors.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NackPolicyError {
    #[error("NACK retry budget must be at least one")]
    ZeroRetryBudget,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sixty_hertz_frame_keeps_the_tuned_budget() {
        let policy = NackPolicy::adaptive(Some(Duration::from_millis(20)))
            .within_frame(Some(Duration::from_micros(16_667)));
        assert_eq!(
            policy,
            NackPolicy::adaptive(Some(Duration::from_millis(20)))
        );
    }

    #[test]
    fn a_hundred_and_twenty_hertz_frame_fits_the_whole_window() {
        let frame = Duration::from_micros(8_333);
        let policy =
            NackPolicy::adaptive(Some(Duration::from_millis(20))).within_frame(Some(frame));
        // The last request still lands inside the frame.
        let window =
            policy.reorder_grace + policy.min_interval * u32::from(policy.max_requests - 1);
        assert!(window <= frame, "{window:?} does not fit in {frame:?}");
        assert!(policy.max_requests >= 1, "a frame must still be asked for");
        assert!(policy.reorder_grace < Duration::from_millis(4));
    }

    #[test]
    fn a_very_short_frame_still_asks_once() {
        // 240 fps: 4.2 ms. One request, and detection as fast as it can be.
        let policy = NackPolicy::adaptive(Some(Duration::from_millis(20)))
            .within_frame(Some(Duration::from_micros(4_167)));
        assert_eq!(policy.max_requests, 1);
        assert!(policy.reorder_grace <= Duration::from_micros(1_042));
    }

    #[test]
    fn an_unknown_frame_interval_changes_nothing() {
        let base = NackPolicy::adaptive(Some(Duration::from_millis(20)));
        assert_eq!(base.within_frame(None), base);
        assert_eq!(base.within_frame(Some(Duration::ZERO)), base);
    }

    #[test]
    fn adaptive_retry_tracks_rtt_within_bounds() {
        assert_eq!(
            NackPolicy::adaptive(Some(Duration::from_millis(20))).min_interval,
            Duration::from_millis(34)
        );
        assert_eq!(
            NackPolicy::adaptive(Some(Duration::from_millis(1))).min_interval,
            Duration::from_millis(12)
        );
        assert_eq!(
            NackPolicy::adaptive(Some(Duration::from_millis(500))).min_interval,
            Duration::from_millis(80)
        );
        assert_eq!(NackPolicy::adaptive(None).max_requests, 4);
    }

    #[test]
    fn whole_frame_request_round_trips_marker() {
        let request = NackRequest::whole_frame(7, 99);
        assert!(request.is_whole_frame());
        let decoded = crate::decode_nack(&crate::encode_nack(&request).unwrap()).unwrap();
        assert!(decoded.is_whole_frame());
        assert_eq!(decoded.frame_id, 7);
    }

    #[test]
    fn rejects_zero_retry_budget() {
        assert!(
            NackPolicy::new(
                Duration::from_millis(1),
                Duration::from_millis(1),
                Duration::from_millis(2),
                0
            )
            .is_err()
        );
    }
}
