//! The one media timeline a session's video and audio share.
//!
//! ScreenCaptureKit timestamps every sample buffer — video and audio — on the
//! host clock, but a viewer's playout clock starts at the first frame it sees.
//! The video encoder therefore rebases its PTS onto the first encoded frame,
//! and audio has to be rebased the same way or the client keeps re-anchoring
//! between two timelines and drops audio as late. This value is that shared
//! origin: the video encoder sets it on its first frame, the audio thread reads
//! it for every packet.
//!
//! Swift does the same thing through `Encoder.streamPts(hostMicros:)`, which it
//! passes into the audio path; it exists as a type here because capture and
//! audio are separate backend traits in the engine.

use std::sync::{Arc, OnceLock};

/// The session's media origin, in host-clock microseconds.
#[derive(Debug, Default)]
pub struct MediaTimeline {
    /// PTS of the first encoded video frame. Set once, by the video encoder, or
    /// up front by a backend that has no encoder (the mock replay).
    base_us: OnceLock<u64>,
}

impl MediaTimeline {
    /// A timeline whose origin is not known yet.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A timeline that already has an origin, for backends that generate their
    /// own PTS (the mock replay starts at zero).
    #[must_use]
    pub fn with_base(base_us: u64) -> Arc<Self> {
        let timeline = Self::default();
        // Cannot fail: `timeline` is local and nothing else has set it.
        if timeline.base_us.set(base_us).is_err() {
            tracing::debug!("media timeline origin was already set");
        }
        Arc::new(timeline)
    }

    /// A timeline whose origin is now.
    ///
    /// The mock replay uses this: it has no encoder to fix the origin, and its
    /// PTS are host-clock values, so audio and the clip start together at 0.
    #[must_use]
    pub fn starting_now() -> Arc<Self> {
        Self::with_base(crate::sys::monotonic_now_us())
    }

    /// The origin, once the first video frame has fixed it.
    #[must_use]
    pub fn base_us(&self) -> Option<u64> {
        self.base_us.get().copied()
    }

    /// Rebases one host-clock PTS, fixing the origin to `pts_us` if this is the
    /// first call.
    ///
    /// This is the video encoder's path and is unchanged from the encoder's
    /// former private `base_pts_us`: the first frame becomes PTS 0.
    #[must_use]
    pub fn rebase_or_init(&self, pts_us: u64) -> u64 {
        let base = *self.base_us.get_or_init(|| pts_us);
        pts_us.saturating_sub(base)
    }

    /// Rebases one host-clock PTS, or `None` while no video frame has fixed the
    /// origin.
    ///
    /// Audio uses this: a packet stamped against an origin it does not share
    /// with video would be scheduled somewhere the viewer never plays.
    #[must_use]
    pub fn rebase(&self, pts_us: u64) -> Option<u64> {
        self.base_us.get().map(|base| pts_us.saturating_sub(*base))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_first_frame_is_zero_and_later_frames_follow() {
        let timeline = MediaTimeline::new();
        assert_eq!(timeline.base_us(), None, "nothing has set the origin yet");
        assert_eq!(timeline.rebase(9_000), None, "audio cannot be placed yet");
        assert_eq!(timeline.rebase_or_init(9_000), 0);
        assert_eq!(timeline.base_us(), Some(9_000));
        assert_eq!(timeline.rebase_or_init(9_020), 20);
        assert_eq!(timeline.rebase(9_040), Some(40));
    }

    #[test]
    fn the_origin_is_set_once_even_from_two_threads() {
        let timeline = MediaTimeline::new();
        let first = Arc::clone(&timeline);
        let second = Arc::clone(&timeline);
        let a = std::thread::spawn(move || first.rebase_or_init(5_000));
        let b = std::thread::spawn(move || second.rebase_or_init(7_000));
        let rebased = [a.join().unwrap(), b.join().unwrap()];
        // Whichever frame won, the other one is placed relative to it and the
        // origin never moves afterwards.
        assert!(rebased.contains(&0));
        let base = timeline.base_us().unwrap();
        assert!(base == 5_000 || base == 7_000, "origin {base}");
    }

    #[test]
    fn a_pre_set_origin_rebases_immediately() {
        let timeline = MediaTimeline::with_base(1_000);
        assert_eq!(timeline.rebase(1_020), Some(20));
    }
}
