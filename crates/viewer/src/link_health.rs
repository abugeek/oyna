//! How the connection feels, in three words, for the dot in the session bar.
//!
//! The phones used to show a green dot and "Sharp" for any live session, so a
//! stream at 12 fps on a congested Wi-Fi looked the same as a perfect one. This
//! turns the numbers every viewer already measures once a second into a grade
//! the person can read, and says when to tell them plainly that it is slow.
//!
//! The grade moves down quickly and up slowly, so one bad second does not flash
//! the dot and one good second does not hide a bad link. The slow hint comes at
//! most once per session, after the link has been poor for a while, because a
//! hint that repeats becomes noise.

/// One second of measurements.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LinkSample {
    /// Round-trip time in milliseconds; `None` until a ping has returned.
    pub rtt_ms: Option<f64>,
    /// Frames that should have been shown in the last second: what reached this
    /// device or was lost on the way. A host sends nothing for a still screen,
    /// so the requested rate alone makes a still screen look like a slow link.
    pub target_fps: f64,
    /// Frames shown in the last second.
    pub presented_fps: f64,
    /// Longest stall in the last second, in ms: how long a ping has gone
    /// unanswered. Not the gap between frames, which a still screen also has.
    pub longest_gap_ms: f64,
}

/// What the dot shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkGrade {
    /// Smooth and quick.
    Good,
    /// Usable, with visible lag or dropped frames.
    Fair,
    /// Hard to use.
    Poor,
}

/// Seconds of a worse reading before the grade drops.
const DOWN_AFTER: u8 = 2;
/// Seconds of a better reading before the grade rises.
const UP_AFTER: u8 = 5;
/// Seconds of `Poor` before the plain-words hint.
const HINT_AFTER: u8 = 6;

/// Hysteresis around [`classify`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkHealth {
    grade: LinkGrade,
    pending: Option<(LinkGrade, u8)>,
    poor_seconds: u8,
    hinted: bool,
    hint_due: bool,
}

impl Default for LinkHealth {
    fn default() -> Self {
        Self::new()
    }
}

impl LinkHealth {
    /// A fresh session starts as `Good`: nothing has been measured to be bad.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            grade: LinkGrade::Good,
            pending: None,
            poor_seconds: 0,
            hinted: false,
            hint_due: false,
        }
    }

    /// The grade the dot shows now.
    #[must_use]
    pub const fn grade(&self) -> LinkGrade {
        self.grade
    }

    /// Applies one second of measurements and returns the grade to show.
    pub fn sample(&mut self, sample: LinkSample) -> LinkGrade {
        let reading = classify(sample);
        if reading == self.grade {
            self.pending = None;
        } else {
            let needed = if worse(reading, self.grade) {
                DOWN_AFTER
            } else {
                UP_AFTER
            };
            let count = match self.pending {
                Some((grade, count)) if grade == reading => count.saturating_add(1),
                _ => 1,
            };
            if count >= needed {
                self.grade = reading;
                self.pending = None;
            } else {
                self.pending = Some((reading, count));
            }
        }
        if self.grade == LinkGrade::Poor {
            self.poor_seconds = self.poor_seconds.saturating_add(1);
            if self.poor_seconds >= HINT_AFTER && !self.hinted {
                self.hinted = true;
                self.hint_due = true;
            }
        } else {
            self.poor_seconds = 0;
        }
        self.grade
    }

    /// `true` once per session, when the person should be told it is slow.
    pub fn take_slow_hint(&mut self) -> bool {
        core::mem::take(&mut self.hint_due)
    }

    /// After a reconnect: the old link's readings say nothing about the new one,
    /// but the hint already shown stays shown.
    pub fn reset_after_reconnect(&mut self) {
        let hinted = self.hinted;
        *self = Self::new();
        self.hinted = hinted;
    }
}

/// One second, without hysteresis.
#[must_use]
pub fn classify(sample: LinkSample) -> LinkGrade {
    let ratio = if sample.target_fps > 0.0 {
        sample.presented_fps / sample.target_fps
    } else {
        1.0
    };
    let rtt = sample.rtt_ms.unwrap_or(0.0);
    if rtt > 180.0 || ratio < 0.5 || sample.longest_gap_ms > 600.0 {
        return LinkGrade::Poor;
    }
    if rtt > 70.0 || ratio < 0.85 || sample.longest_gap_ms > 200.0 {
        return LinkGrade::Fair;
    }
    LinkGrade::Good
}

const fn rank(grade: LinkGrade) -> u8 {
    match grade {
        LinkGrade::Good => 0,
        LinkGrade::Fair => 1,
        LinkGrade::Poor => 2,
    }
}

const fn worse(a: LinkGrade, b: LinkGrade) -> bool {
    rank(a) > rank(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> LinkSample {
        LinkSample {
            rtt_ms: Some(12.0),
            target_fps: 60.0,
            presented_fps: 60.0,
            longest_gap_ms: 20.0,
        }
    }

    fn poor() -> LinkSample {
        LinkSample {
            rtt_ms: Some(250.0),
            target_fps: 60.0,
            presented_fps: 20.0,
            longest_gap_ms: 900.0,
        }
    }

    fn fair() -> LinkSample {
        LinkSample {
            rtt_ms: Some(90.0),
            ..good()
        }
    }

    #[test]
    fn each_measure_alone_can_lower_the_grade() {
        assert_eq!(classify(good()), LinkGrade::Good);
        assert_eq!(classify(fair()), LinkGrade::Fair);
        let low_fps = LinkSample {
            presented_fps: 25.0,
            ..good()
        };
        assert_eq!(classify(low_fps), LinkGrade::Poor);
        let stall = LinkSample {
            longest_gap_ms: 300.0,
            ..good()
        };
        assert_eq!(classify(stall), LinkGrade::Fair);
    }

    #[test]
    fn a_still_screen_is_good_but_an_unanswered_ping_is_not() {
        let still = LinkSample {
            target_fps: 1.0,
            presented_fps: 1.0,
            longest_gap_ms: 0.0,
            ..good()
        };
        assert_eq!(classify(still), LinkGrade::Good);
        let unanswered = LinkSample {
            longest_gap_ms: 1_000.0,
            ..still
        };
        assert_eq!(classify(unanswered), LinkGrade::Poor);
    }

    #[test]
    fn no_ping_yet_and_no_target_are_not_bad() {
        let sample = LinkSample {
            rtt_ms: None,
            target_fps: 0.0,
            presented_fps: 0.0,
            longest_gap_ms: 0.0,
        };
        assert_eq!(classify(sample), LinkGrade::Good);
    }

    #[test]
    fn one_bad_second_does_not_flash_the_dot() {
        let mut health = LinkHealth::new();
        assert_eq!(health.sample(poor()), LinkGrade::Good);
        assert_eq!(health.sample(good()), LinkGrade::Good);
        assert_eq!(health.sample(poor()), LinkGrade::Good);
        assert_eq!(health.sample(poor()), LinkGrade::Poor);
    }

    #[test]
    fn the_grade_rises_slowly() {
        let mut health = LinkHealth::new();
        health.sample(poor());
        health.sample(poor());
        for _ in 0..4 {
            assert_eq!(health.sample(good()), LinkGrade::Poor);
        }
        assert_eq!(health.sample(good()), LinkGrade::Good);
    }

    #[test]
    fn the_slow_hint_comes_once_after_a_while() {
        let mut health = LinkHealth::new();
        let mut hints = 0;
        for _ in 0..30 {
            health.sample(poor());
            if health.take_slow_hint() {
                hints += 1;
            }
        }
        assert_eq!(hints, 1);
        health.reset_after_reconnect();
        for _ in 0..30 {
            health.sample(poor());
            assert!(!health.take_slow_hint(), "never twice in one session");
        }
    }

    #[test]
    fn a_reconnect_forgets_the_old_link() {
        let mut health = LinkHealth::new();
        health.sample(poor());
        health.sample(poor());
        health.reset_after_reconnect();
        assert_eq!(health.grade(), LinkGrade::Good);
    }
}
