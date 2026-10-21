//! NACK policy for FEC-first reassembly.
//!
//! A missing shard must not trigger an immediate NACK: Wi-Fi AMPDU block-ack
//! retransmissions can reorder packets by 0.5-1.5 ms. The reassembler waits a
//! short reorder or tail grace period, lets Reed-Solomon heal what it can, and
//! only asks for enough data shards to reach `K`.

use std::time::Duration;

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
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn rejects_zero_retry_budget() {
        assert!(NackPolicy::new(
            Duration::from_millis(1),
            Duration::from_millis(1),
            Duration::from_millis(2),
            0
        )
        .is_err());
    }
}
