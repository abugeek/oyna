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
pub const STILL_AFTER: std::time::Duration = std::time::Duration::from_millis(400);

/// How long to wait for the refinement frame before giving up until the next
/// change. A capture that never delivers the frame must not refine forever.
pub const REFINE_WINDOW: std::time::Duration = std::time::Duration::from_millis(400);

/// Minimum time between two refinements.
///
/// A desktop is rarely truly still: a clock, a cursor blink or an animated UI
/// changes a few pixels every second. Without a cooldown those pauses each
/// produced a full keyframe (measured every 1.7 s on 2026-11-03), which is a
/// stream of IDR bursts, not a refinement.
pub const REFINE_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(3);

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
    /// Earliest time the next refinement may start.
    cooldown_us: u64,
    next_allowed_us: u64,
    last_encoded_seen: u64,
    /// The capture's count of frames whose content actually changed.
    last_motion_seen: u64,
    /// When that content was encoded. Frames sent only to catch up with small
    /// changes do not move it, so they cannot postpone the refinement.
    last_motion_us: u64,
    refining_since_us: Option<u64>,
    refined: bool,
    /// When the last refinement was served. A backend that cannot report
    /// motion frames still re-arms on the next real frame after this (an
    /// encoded frame inside the window is the refinement itself).
    refined_at_us: u64,
    /// Whether refinement is wanted at all. Off in game mode.
    enabled: bool,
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
            cooldown_us: u64::try_from(REFINE_COOLDOWN.as_micros()).unwrap_or(u64::MAX),
            next_allowed_us: 0,
            last_encoded_seen: 0,
            last_motion_seen: 0,
            last_motion_us: 0,
            refining_since_us: None,
            refined: false,
            refined_at_us: 0,
            enabled: true,
        }
    }

    /// Turns refinement on or off, which is what a Desk/Game switch does.
    ///
    /// Sharp-text refinement spends a keyframe on a still screen so text stays
    /// crisp. That is a desk-mode trade: in game mode a keyframe is a latency
    /// spike and a game is never still, so the plan turns it off. Turning it
    /// off also forgets the pass in flight, so a switch back to desk starts a
    /// fresh still period rather than finishing one that began in a game.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.refining_since_us = None;
        self.refined = false;
        self.next_allowed_us = 0;
    }

    /// Whether refinement is wanted.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// Feeds one observation. Call on every session tick (a ping arrives about
    /// four times a second, which is plenty for a 250 ms threshold).
    ///
    /// `last_encoded_us` is the host-clock timestamp of the newest encoded
    /// frame, or zero before the first frame. `motion_frames` is the capture's
    /// count of frames whose content actually changed.
    pub fn observe(
        &mut self,
        now_us: u64,
        last_encoded_us: u64,
        motion_frames: u64,
    ) -> Option<RefineStep> {
        if !self.enabled {
            // Still track the frame counters, so re-enabling does not see a
            // burst of "new content" that never happened.
            self.last_encoded_seen = last_encoded_us;
            if motion_frames != self.last_motion_seen {
                self.last_motion_seen = motion_frames;
                self.last_motion_us = last_encoded_us;
            }
            return None;
        }
        let new_frame = last_encoded_us != self.last_encoded_seen;
        self.last_encoded_seen = last_encoded_us;

        // Only new content re-arms the next still period. The refinement's own
        // keyframe, an encoder reconfigure, or a viewer keyframe request all
        // produce frames for the same picture, so they cannot loop the pass.
        if motion_frames != self.last_motion_seen {
            self.last_motion_seen = motion_frames;
            // The count can move just before its frame leaves the encoder.
            self.last_motion_us = if new_frame { last_encoded_us } else { now_us };
            self.refined = false;
        }

        if new_frame && let Some(_) = self.refining_since_us.take() {
            // The refinement frame reached the encoder. Treat the still period
            // as served; new content will re-arm it.
            self.refined = true;
            self.refined_at_us = now_us;
            self.next_allowed_us = now_us.saturating_add(self.cooldown_us);
            return Some(RefineStep::Finish);
        }

        // A backend that cannot count motion frames (the capture interface
        // allows it) still re-arms: an encoded frame well after the
        // refinement's own frame is new content.
        let counts_motion = self.last_motion_seen != 0;
        if new_frame
            && !counts_motion
            && self.refined
            && now_us.saturating_sub(self.refined_at_us) >= self.window_us
        {
            self.refined = false;
        }

        if let Some(since) = self.refining_since_us {
            if now_us.saturating_sub(since) >= self.window_us {
                self.refining_since_us = None;
                self.refined = true;
                self.next_allowed_us = now_us.saturating_add(self.cooldown_us);
                return Some(RefineStep::Finish);
            }
            return None;
        }

        let still_since_us = if counts_motion {
            self.last_motion_us
        } else {
            last_encoded_us
        };
        if !self.refined
            && now_us >= self.next_allowed_us
            && last_encoded_us != 0
            && now_us.saturating_sub(still_since_us) >= self.still_after_us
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

    fn refiner() -> StillRefiner {
        StillRefiner::new(
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(400),
        )
    }

    #[test]
    fn a_disabled_refiner_never_starts() {
        // Game mode turns refinement off: a keyframe is a latency spike and a
        // game is never still.
        let mut refiner = refiner();
        refiner.set_enabled(false);
        assert!(!refiner.enabled());
        let last = 1_000 * MS;
        for tick in 0..40 {
            let now = last + tick * 100 * MS;
            assert_eq!(refiner.observe(now, last, 0), None);
        }
    }

    #[test]
    fn re_enabling_starts_a_fresh_still_period() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        // A pass begins in desk mode.
        assert_eq!(
            refiner.observe(last + 251 * MS, last, 0),
            Some(RefineStep::Start)
        );
        // The switch to game mode forgets it rather than finishing it.
        refiner.set_enabled(false);
        assert_eq!(refiner.observe(last + 300 * MS, last + 290 * MS, 0), None);
        // Back in desk mode, the still period starts again from now.
        refiner.set_enabled(true);
        assert_eq!(refiner.observe(last + 400 * MS, last + 290 * MS, 0), None);
        assert_eq!(
            refiner.observe(last + 700 * MS, last + 290 * MS, 0),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn a_disabled_refiner_does_not_see_a_burst_of_new_content() {
        // The frame counters keep moving while refinement is off; re-enabling
        // must not read that as content that never happened.
        let mut refiner = refiner();
        refiner.set_enabled(false);
        let last = 1_000 * MS;
        for tick in 0..10 {
            refiner.observe(last + tick * 100 * MS, last + tick * 100 * MS, tick + 1);
        }
        refiner.set_enabled(true);
        // The counters are current, so the first observation is not a "new
        // frame" and does not finish a pass that never started.
        assert_eq!(
            refiner.observe(last + 1_000 * MS, last + 900 * MS, 10),
            None
        );
        // Once the screen has been still long enough, the pass starts.
        assert_eq!(
            refiner.observe(last + 1_200 * MS, last + 900 * MS, 10),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn a_moving_screen_is_never_refined() {
        let mut refiner = refiner();
        for tick in 0..40 {
            let now = tick * 100 * MS;
            // Every frame is new content.
            assert_eq!(refiner.observe(now, now, tick + 1), None);
        }
    }

    #[test]
    fn a_new_frame_rearms_without_motion_counts() {
        // Backends that cannot count motion frames report a constant here.
        let mut refiner = refiner();
        let last = 1_000 * MS;
        assert_eq!(
            refiner.observe(last + 251 * MS, last, 0),
            Some(RefineStep::Start)
        );
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS, 0),
            Some(RefineStep::Finish)
        );
        // New content an encoded frame later re-arms the still period.
        assert_eq!(refiner.observe(last + 1_000 * MS, last + 900 * MS, 0), None);
        // The cooldown still applies.
        assert_eq!(refiner.observe(last + 2_000 * MS, last + 900 * MS, 0), None);
        assert_eq!(
            refiner.observe(last + 3_400 * MS, last + 900 * MS, 0),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn a_quiet_screen_refines_once_and_restores() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let motion = 7;
        assert_eq!(refiner.observe(last + 100 * MS, last, motion), None);
        assert_eq!(
            refiner.observe(last + 251 * MS, last, motion),
            Some(RefineStep::Start)
        );
        // The refine keyframe lands; the session restores the target.
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS, motion),
            Some(RefineStep::Finish)
        );
        // Still quiet: no second refinement for the same still period.
        assert_eq!(
            refiner.observe(last + 900 * MS, last + 290 * MS, motion),
            None
        );
        // New content after the cooldown re-arms, then stops: a new
        // refinement is due.
        assert_eq!(
            refiner.observe(last + 4_000 * MS, last + 3_990 * MS, motion + 1),
            None
        );
        assert_eq!(
            refiner.observe(last + 4_391 * MS, last + 3_990 * MS, motion + 1),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn catch_up_frames_neither_delay_nor_repeat_the_refinement() {
        // The capture sends small changes about ten times a second without
        // counting them as motion.
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let starts: Vec<u64> = (1..100)
            .filter(|tick| {
                let now = last + tick * 100 * MS;
                refiner.observe(now, now - 10 * MS, 7) == Some(RefineStep::Start)
            })
            .collect();
        assert_eq!(starts, [4]);
    }

    #[test]
    fn a_missing_refine_frame_times_out_without_looping() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let motion = 3;
        assert_eq!(
            refiner.observe(last + 251 * MS, last, motion),
            Some(RefineStep::Start)
        );
        assert_eq!(refiner.observe(last + 500 * MS, last, motion), None);
        assert_eq!(
            refiner.observe(last + 700 * MS, last, motion),
            Some(RefineStep::Finish)
        );
        assert_eq!(refiner.observe(last + 900 * MS, last, motion), None);
    }

    #[test]
    fn the_refinement_frame_does_not_arm_another_refinement() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let motion = 11;
        assert_eq!(
            refiner.observe(last + 251 * MS, last, motion),
            Some(RefineStep::Start)
        );
        // The keyframe lands, then the encoder emits a second frame for the
        // same still image: neither may start a new refinement.
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS, motion),
            Some(RefineStep::Finish)
        );
        assert_eq!(
            refiner.observe(last + 320 * MS, last + 310 * MS, motion),
            None
        );
        for tick in 0..20 {
            let now = last + (400 + tick * 100) * MS;
            assert_eq!(refiner.observe(now, last + 310 * MS, motion), None);
        }
        // Real motion re-arms the next still period.
        assert_eq!(
            refiner.observe(last + 3_000 * MS, last + 2_990 * MS, motion + 1),
            None
        );
        assert_eq!(
            refiner.observe(last + 3_300 * MS, last + 2_990 * MS, motion + 1),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn new_motion_arms_the_next_still_period() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let mut motion = 0;
        assert_eq!(
            refiner.observe(last + 251 * MS, last, motion),
            Some(RefineStep::Start)
        );
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS, motion),
            Some(RefineStep::Finish)
        );
        // Someone scrolls again, after the cooldown.
        motion += 1;
        assert_eq!(
            refiner.observe(last + 4_000 * MS, last + 3_990 * MS, motion),
            None
        );
        motion += 1;
        assert_eq!(
            refiner.observe(last + 4_100 * MS, last + 4_090 * MS, motion),
            None
        );
        // Then stops: a new refinement is due.
        let quiet = last + 4_090 * MS;
        assert_eq!(
            refiner.observe(quiet + 401 * MS, quiet, motion),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn a_second_refinement_waits_for_the_cooldown() {
        let mut refiner = refiner();
        let last = 1_000 * MS;
        let motion = 3;
        assert_eq!(
            refiner.observe(last + 251 * MS, last, motion),
            Some(RefineStep::Start)
        );
        assert_eq!(
            refiner.observe(last + 300 * MS, last + 290 * MS, motion),
            Some(RefineStep::Finish)
        );
        // New content immediately after the refinement arms the still timer,
        // but the cooldown holds the next pass.
        assert_eq!(
            refiner.observe(last + 400 * MS, last + 390 * MS, motion + 1),
            None
        );
        let quiet = last + 390 * MS;
        assert_eq!(refiner.observe(quiet + 300 * MS, quiet, motion + 1), None);
        assert_eq!(
            refiner.observe(quiet + 3_500 * MS, quiet, motion + 1),
            Some(RefineStep::Start)
        );
    }

    #[test]
    fn no_frame_yet_never_refines() {
        let mut refiner = StillRefiner::default();
        assert_eq!(refiner.observe(10_000_000, 0, 0), None);
    }
}
