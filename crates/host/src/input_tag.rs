//! The highest input sequence a session has applied (Phase 3 plan 14 M7).
//!
//! Every captured frame is stamped with this, so the viewer can subtract the
//! moment it sent that input and get the whole input-to-photon path without a
//! camera. The host does not need to know anything else about the measurement.

use std::sync::atomic::{AtomicU64, Ordering};

/// The highest input sequence this session has applied.
///
/// Shared between the input path (which notes sequences) and the video path
/// (which reads the current value when a frame is captured). Lock-free: the
/// input path runs at up to a thousand events per second and must never wait on
/// the encoder.
#[derive(Debug)]
pub struct InputTag {
    /// Stored as `seq + 1` so zero means "nothing applied yet". A `u64` rather
    /// than a `u32` so the increment cannot overflow.
    highest: AtomicU64,
}

impl Default for InputTag {
    fn default() -> Self {
        Self::new()
    }
}

impl InputTag {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            highest: AtomicU64::new(0),
        }
    }

    /// Records that input `seq` has been applied.
    ///
    /// Out-of-order sequences are fine: the tag is the highest applied, not the
    /// highest contiguous, because a frame captured after an out-of-order input
    /// was applied really does contain it.
    pub fn note(&self, seq: u32) {
        self.highest
            .fetch_max(u64::from(seq) + 1, Ordering::Relaxed);
    }

    /// The highest applied sequence, or `None` before the first input.
    #[must_use]
    pub fn get(&self) -> Option<u32> {
        match self.highest.load(Ordering::Relaxed) {
            0 => None,
            stored => u32::try_from(stored - 1).ok(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn nothing_applied_yet_is_none() {
        assert_eq!(InputTag::new().get(), None);
    }

    #[test]
    fn sequence_zero_is_a_real_sequence() {
        let tag = InputTag::new();
        tag.note(0);
        assert_eq!(tag.get(), Some(0));
    }

    #[test]
    fn the_highest_applied_wins() {
        let tag = InputTag::new();
        tag.note(5);
        tag.note(3);
        assert_eq!(tag.get(), Some(5));
        tag.note(9);
        assert_eq!(tag.get(), Some(9));
    }

    #[test]
    fn the_largest_sequence_round_trips() {
        let tag = InputTag::new();
        tag.note(u32::MAX);
        assert_eq!(tag.get(), Some(u32::MAX));
    }
}
