//! The frame rate a session should run at, given the screen showing it.
//!
//! Game mode streams at the refresh of the screen the viewer is watching,
//! capped by what the host can produce and by what the person set. The viewer
//! is the only side that knows its own screen, so it sends `SET_DISPLAY`; the
//! host answers with `maxFps` in its capabilities document.
//!
//! A viewer that has not said what its screen is gets the policy cap. Guessing
//! low would waste a fast screen, and the first `SET_DISPLAY` corrects it.

use oyna_protocol::DisplayCapability;

/// The highest frame rate any session may run at.
///
/// Above this the encoder's own limits and the transport's pacing stop being
/// worth the frames, and a viewer that asks for more is asking for duplicates.
pub const MAX_FPS: u32 = 240;

/// What a session knows about the screen showing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayPolicy {
    /// The screen the viewer is watching, once it has said.
    viewer: Option<DisplayCapability>,
    /// The highest rate this host can produce, or `0` when it cannot tell.
    host_max_fps: u32,
    /// What the person set.
    policy_cap: u32,
}

impl DisplayPolicy {
    /// A policy for a host that can produce `host_max_fps` and whose person set
    /// `policy_cap`.
    ///
    /// `host_max_fps` is `None` on a platform that cannot report its output
    /// refresh; that is treated as no cap rather than as zero, because a host
    /// that cannot tell is not a host that cannot scan.
    #[must_use]
    pub fn new(host_max_fps: Option<u16>, policy_cap: u32) -> Self {
        Self {
            viewer: None,
            host_max_fps: u32::from(host_max_fps.unwrap_or(0)),
            policy_cap,
        }
    }

    /// Records the screen the viewer is watching.
    ///
    /// Returns the new cap when it changed, so the caller knows whether the
    /// encoder has to be retargeted. A viewer that moves to another screen
    /// sends this again, which is what keeps a session on a 60 Hz laptop from
    /// asking for 120 fps.
    pub fn set_viewer(&mut self, display: DisplayCapability) -> Option<u32> {
        let before = self.fps_cap();
        self.viewer = Some(display);
        let after = self.fps_cap();
        (after != before).then_some(after)
    }

    /// The screen the viewer is watching, once it has said.
    #[must_use]
    pub fn viewer(&self) -> Option<DisplayCapability> {
        self.viewer
    }

    /// The highest frame rate this session may run at.
    ///
    /// Three caps, and the smallest wins: the viewer's screen, because a frame
    /// the screen cannot show is wasted; the host's output refresh, because a
    /// frame the display cannot scan out is a duplicate; and the policy cap,
    /// which is what the person set.
    #[must_use]
    pub fn fps_cap(&self) -> u32 {
        let policy = self.policy_cap.clamp(1, MAX_FPS);
        let host = if self.host_max_fps == 0 {
            MAX_FPS
        } else {
            self.host_max_fps.clamp(1, MAX_FPS)
        };
        let viewer = self.viewer.map_or(policy, |display| {
            u32::from(display.max_hz).clamp(1, MAX_FPS)
        });
        viewer.min(host).min(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_viewer_that_has_not_said_gets_the_policy_cap() {
        let policy = DisplayPolicy::new(Some(144), 120);
        assert_eq!(policy.viewer(), None);
        assert_eq!(policy.fps_cap(), 120);
    }

    #[test]
    fn a_slow_screen_lowers_the_cap() {
        let mut policy = DisplayPolicy::new(Some(144), 120);
        assert_eq!(policy.set_viewer(DisplayCapability::fixed(60)), Some(60));
        assert_eq!(policy.fps_cap(), 60);
    }

    #[test]
    fn a_fast_screen_does_not_raise_the_policy_cap() {
        let mut policy = DisplayPolicy::new(Some(240), 60);
        assert_eq!(
            policy.set_viewer(DisplayCapability::fixed(240)),
            None,
            "the cap did not change, so the encoder has nothing to do"
        );
        assert_eq!(policy.fps_cap(), 60);
    }

    #[test]
    fn the_host_output_refresh_caps_a_fast_screen() {
        let mut policy = DisplayPolicy::new(Some(60), 120);
        policy.set_viewer(DisplayCapability::fixed(120));
        assert_eq!(
            policy.fps_cap(),
            60,
            "a frame the display cannot scan out is a duplicate"
        );
    }

    #[test]
    fn a_host_that_cannot_report_its_refresh_does_not_cap() {
        let mut policy = DisplayPolicy::new(None, 120);
        policy.set_viewer(DisplayCapability::fixed(240));
        assert_eq!(policy.fps_cap(), 120);
    }

    #[test]
    fn moving_to_a_slower_screen_lowers_the_cap_again() {
        let mut policy = DisplayPolicy::new(Some(240), 240);
        assert_eq!(policy.set_viewer(DisplayCapability::fixed(120)), Some(120));
        assert_eq!(policy.set_viewer(DisplayCapability::fixed(60)), Some(60));
        assert_eq!(policy.fps_cap(), 60);
    }

    #[test]
    fn the_same_screen_twice_changes_nothing() {
        let mut policy = DisplayPolicy::new(Some(240), 240);
        policy.set_viewer(DisplayCapability::variable(120, 48));
        assert_eq!(
            policy.set_viewer(DisplayCapability::variable(120, 48)),
            None
        );
    }

    #[test]
    fn a_variable_screen_is_capped_by_its_top_rate() {
        let mut policy = DisplayPolicy::new(Some(240), 240);
        policy.set_viewer(DisplayCapability::variable(144, 48));
        assert_eq!(
            policy.fps_cap(),
            144,
            "the bottom of the range is not the cap: the screen can follow us up"
        );
    }

    #[test]
    fn a_zero_rate_is_read_as_one_rather_than_as_no_cap() {
        // `SetDisplay::from_control` refuses a zero, so this only happens if a
        // caller builds one by hand. One frame per second is wrong but safe;
        // no cap at all would be wrong and unsafe.
        let mut policy = DisplayPolicy::new(Some(240), 240);
        policy.set_viewer(DisplayCapability::fixed(0));
        assert_eq!(policy.fps_cap(), 1);
    }

    #[test]
    fn nothing_goes_above_the_ceiling() {
        let mut policy = DisplayPolicy::new(Some(1000), 1000);
        policy.set_viewer(DisplayCapability::fixed(1000));
        assert_eq!(policy.fps_cap(), MAX_FPS);
    }
}
