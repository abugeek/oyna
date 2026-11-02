//! Still-screen refinement (plan 07 M2).
//!
//! Scrolling and video lower the link bitrate, so the last frame can be soft
//! when the screen stops. After a short quiet period the host re-encodes the
//! cached frame once at the session's full bitrate; the viewer gets a sharp
//! still image and the session goes quiet again.
//!
//! The detector is pure: the caller feeds it the host clock and the timestamp
//! of the last encoded frame, and applies the returned step to the capture
//! handle. That keeps the timing testable with a fake clock and no encoder.

/// How long the screen must be unchanged before a refinement frame.
pub const STILL_AFTER: std::time::Duration = std::time::Duration::from_millis(250);

/// How long to wait for the refinement frame before giving up until the next
/// change. A capture that never delivers the frame must not refine forever.
pub const REFINE_WINDOW: std::time::Duration = std::time::Duration::from_millis(400);

/// Frames this soon after the refinement are the capture re-encoding the same
/// still image (the keyframe and an encoder reconfigure), not new motion.
pub const REFINE_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

/// What the session should do with the capture handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefineStep {
    /// Latch the session's full bitrate and request a keyframe.
    Start,
    /// Restore the current encoder target's bitrate.
    Finish,
}

/// Tracks quiet periods and asks for one refinement frame each.
#[derive(Debug, Clone)]
pub struct StillRefiner {
    still_after_us: u64,
    window_us: u64,
    grace_us: u64,
    last_encoded_seen: u64,
    refining_since_us: Option<u64>,
    refined: bool,
    /// When the refinement frame was seen. A frame that arrives right after it
    /// is the capture re-encoding the same still image, not new motion.
    refined_at_us: Option<u64>,
}

impl Default for StillRefiner {
    fn default() -> Self {
        Self::new(STILL_AFTER, REFINE_WINDOW)
    }
}

impl StillRefiner {
    /// A detector with explicit timings (tests use short ones).
    #[must_use]
    pub fn new(still_after: std::time::Duration, window: std::time::Duration) -> Self {
        Self {
            still_after_us: u64::try_from(still_after.as_micros()).unwrap_or(u64::MAX),
            window_us: u64::try_from(window.as_micros()).unwrap_or(u64::MAX),
            grace_us: u64::try_from(REFINE_GRACE.min(window).as_micros()).unwrap_or(u64::MAX),
            last_encoded_seen: 0,
            refining_since_us: None,
            refined: false,
            refined_at_us: None,
        }
    }

    /// Feeds one observation. Call on every session tick (a ping arrives about
    /// four times a second, which is plenty for a 250 ms threshold).
    ///
    /// `last_encoded_us` is the host-clock timestamp of the newest encoded
    /// frame, or zero before the first frame.
    pub fn observe(&mut self, now_us: u64, last_encoded_us: u64) -> Option<RefineStep> {
        let new_frame = last_encoded_us != self.last_encoded_seen;
        self.last_encoded_seen = last_encoded_us;

        if new_frame {
            if self.refining_since_us.take().is_some() {
                // The refinement frame reached the encoder. Treat the still
                // period as served; motion will reset it.
                self.refined = true;
                self.refined_at_us = Some(now_us);
                return Some(RefineStep::Finish);
            }
            // The capture can emit more than one frame for the same still image
            // (the refine keyframe and the encoder's reconfigure). Those are
            // not motion, so they must not arm another refinement.
            let own_refinement = self
                .refined_at_us
                .is_some_and(|at| now_us.saturating_sub(at) <= self.grace_us);
            if !own_refinement {
                self.refined = false;
                self.refined_at_us = None;
            }
        }

        if let Some(since) = self.refining_since_us {
            if now_us.saturating_sub(since) >= self.window_us {
                self.refining_since_us = None;
                self.refined = true;
                self.refined_at_us = Some(now_us);
                return Some(RefineStep::Finish);
            }
            return None;
        }

        if !self.refined
            && last_encoded_us != 0
            && now_us.saturating_sub(last_encoded_us) >= self.still_after_us
        {
            self.refining_since_us = Some(now_us);
            return Some(RefineStep::Start);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000;

    #[test]
    fn a_moving_screen_is_never_refined() {
        let mut refiner = StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        );
        for tick in 0..40 {
            let now = tick * 100 * MS;
            assert_eq!(refiner.observe(now, now), None);
        }
    }

    #[test]
    fn a_quiet_screen_refines_once_and_restores() {
        let mut refiner = StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        );
        let last = 1_000 * MS;
        assert_eq!(refiner.observe(last + 100 * MS, last), None);
        assert_eq!(
            refiner.observe(last + 251 * MS, last),
            Some(RefineStep::Start)
        );
        // The refine keyframe lands; the session restores the target.
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS),
            Some(RefineStep::Finish)
        );
        // Still quiet: no second refinement for the same still period.
        assert_eq!(refiner.observe(last + 900 * MS, last + 290 * MS), None);
    }

    #[test]
    fn a_missing_refine_frame_times_out_without_looping() {
        let mut refiner = StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        );
        let last = 1_000 * MS;
        assert_eq!(
            refiner.observe(last + 251 * MS, last),
            Some(RefineStep::Start)
        );
        assert_eq!(refiner.observe(last + 500 * MS, last), None);
        assert_eq!(
            refiner.observe(last + 700 * MS, last),
            Some(RefineStep::Finish)
        );
        assert_eq!(refiner.observe(last + 900 * MS, last), None);
    }

    #[test]
    fn new_motion_arms_the_next_still_period() {
        let mut refiner = StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        );
        let last = 1_000 * MS;
        assert_eq!(
            refiner.observe(last + 251 * MS, last),
            Some(RefineStep::Start)
        );
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS),
            Some(RefineStep::Finish)
        );
        // Someone scrolls again.
        assert_eq!(refiner.observe(last + 400 * MS, last + 390 * MS), None);
        assert_eq!(refiner.observe(last + 500 * MS, last + 490 * MS), None);
        // Then stops: a new refinement is due.
        let quiet = last + 490 * MS;
        assert_eq!(
            refiner.observe(quiet + 251 * MS, quiet),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn the_refinement_frame_does_not_arm_another_refinement() {
        let mut refiner = StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        );
        let last = 1_000 * MS;
        assert_eq!(
            refiner.observe(last + 251 * MS, last),
            Some(RefineStep::Start)
        );
        // The keyframe lands, then the encoder emits a second frame for the
        // same still image: neither may start a new refinement.
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS),
            Some(RefineStep::Finish)
        );
        assert_eq!(refiner.observe(last + 320 * MS, last + 310 * MS), None);
        // No more refinement until the screen actually changes.
        for tick in 0..20 {
            assert_eq!(
                refiner.observe(last + (400 + tick * 100) * MS, last + 310 * MS),
                None
            );
        }
        // Real motion re-arms the next still period.
        assert_eq!(refiner.observe(last + 3000 * MS, last + 2990 * MS), None);
        assert_eq!(
            refiner.observe(last + 3300 * MS, last + 2990 * MS),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn no_frame_yet_never_refines() {
        let mut refiner = StillRefiner::default();
        assert_eq!(refiner.observe(10_000_000, 0), None);
    }
}
