//!
//! Whether a session should match the viewer's screen.
//!
//! Matching means adding a virtual display shaped like the viewer and making it
//! the only display, which blanks the PC's own screen for the session. That is
//! disruptive, so it is a choice with three parts: a persistent setting, a
//! per-session override, and a confirmation the first time only.
//!
//! The rules live here, away from the display and the UI, so they can be tested
//! without either.

use serde::{Deserialize, Serialize};

/// A screen's shape: how many pixels and how often.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenMode {
    pub width: u32,
    pub height: u32,
    /// The refresh in millihertz, so 59.94 Hz and 60 Hz are different modes.
    pub refresh_millihz: u32,
}

impl ScreenMode {
    #[must_use]
    pub fn new(width: u32, height: u32, refresh_millihz: u32) -> Self {
        Self {
            width,
            height,
            refresh_millihz,
        }
    }

    /// The rate as a person would say it: `120`, `59.94`.
    #[must_use]
    pub fn refresh_hz(&self) -> f64 {
        f64::from(self.refresh_millihz) / 1000.0
    }
}

/// Parses `2732x2048@120` into a screen mode.
///
/// The rate may have a fraction, because 59.94 Hz is a real mode and rounding it
/// to 60 would ask the display for something it does not have. It is read as
/// digits rather than as a float, so `59.94` is exactly 59940 millihertz and not
/// whatever the nearest double happens to be.
#[must_use]
pub fn parse_mode(text: &str) -> Option<ScreenMode> {
    let (size, rate) = text.split_once('@')?;
    let (width, height) = size.split_once('x')?;
    let width: u32 = width.trim().parse().ok()?;
    let height: u32 = height.trim().parse().ok()?;
    let refresh_millihz = parse_millihz(rate)?;
    if width == 0 || height == 0 || !(1_000..=1_000_000).contains(&refresh_millihz) {
        return None;
    }
    Some(ScreenMode::new(width, height, refresh_millihz))
}

/// `59.94` as 59940. More than three decimal places is refused rather than
/// silently truncated, because a rate that precise is a typo.
fn parse_millihz(text: &str) -> Option<u32> {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    if fraction.len() > 3 || !fraction.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let whole: u32 = whole.parse().ok()?;
    // `94` is 940 millihertz, `002` is 2, and no fraction is 0.
    let mut fraction = fraction.to_string();
    while fraction.len() < 3 {
        fraction.push('0');
    }
    let milli: u32 = fraction.parse().ok()?;
    whole.checked_mul(1000)?.checked_add(milli)
}

impl std::fmt::Display for ScreenMode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{}x{} at {} Hz",
            self.width,
            self.height,
            self.refresh_hz()
        )
    }
}

/// What the person has chosen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchChoice {
    /// The persistent setting in WinUI settings. `None` means it has never been
    /// touched, and the default applies.
    pub enabled: Option<bool>,
    /// The per-session override next to Desk/Game/Auto. `None` follows the
    /// persistent setting.
    pub session: Option<bool>,
    /// Whether the person has already been told the PC's screen goes dark.
    pub confirmed: bool,
}

impl MatchChoice {
    /// What the person asked for, before the default is applied.
    #[must_use]
    pub fn wanted(&self) -> Option<bool> {
        self.session.or(self.enabled)
    }
}

/// Why a session is not matching the viewer's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveAlone {
    /// The switch is off, either persistently or for this session.
    SwitchedOff,
    /// The person was asked and said no.
    Declined,
    /// The PC's display already runs at least the viewer's rate, so matching
    /// would gain nothing and churn the topology for it.
    AlreadyFastEnough,
    /// The virtual display driver is not installed.
    NoDriver,
}

impl LeaveAlone {
    /// The sentence the session shows, so a person is never left wondering why
    /// the picture is not what they asked for.
    #[must_use]
    pub fn explanation(&self) -> &'static str {
        match self {
            Self::SwitchedOff => "Matching the viewer's screen is off",
            Self::Declined => "Matching the viewer's screen was declined for this session",
            Self::AlreadyFastEnough => "This PC's display already runs at the viewer's rate",
            Self::NoDriver => "The virtual display driver is not installed",
        }
    }
}

/// What to do about the viewer's screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchDecision {
    /// Add the virtual display and make it the only one.
    Match,
    /// Ask first, because the PC's screen will go dark. The answer is
    /// remembered, so this happens once.
    Ask,
    /// Use the PC's display as it is.
    LeaveAlone(LeaveAlone),
}

/// Decides whether to match.
///
/// `driver_available` is whether the virtual display driver is installed: with
/// no driver there is nothing to match with, and the option is hidden rather
/// than offered and failing.
///
/// The default is on when the viewer's rate is higher than the PC's, which is
/// the case matching exists for. When the PC's display is already at least as
/// fast, matching would gain nothing and would blank the screen for nothing, so
/// it is left alone whatever the setting says.
#[must_use]
pub fn decide(
    choice: MatchChoice,
    viewer: ScreenMode,
    host: ScreenMode,
    driver_available: bool,
) -> MatchDecision {
    if !driver_available {
        return MatchDecision::LeaveAlone(LeaveAlone::NoDriver);
    }
    if choice.wanted() == Some(false) {
        return MatchDecision::LeaveAlone(LeaveAlone::SwitchedOff);
    }
    if host.refresh_millihz >= viewer.refresh_millihz {
        return MatchDecision::LeaveAlone(LeaveAlone::AlreadyFastEnough);
    }
    if !choice.confirmed {
        return MatchDecision::Ask;
    }
    MatchDecision::Match
}

/// The decision after the person answered the confirmation.
///
/// Declining turns the switch off for this session and leaves the screen alone;
/// agreeing matches and remembers the answer.
#[must_use]
pub fn after_asking(choice: MatchChoice, agreed: bool) -> (MatchChoice, MatchDecision) {
    if agreed {
        (
            MatchChoice {
                confirmed: true,
                ..choice
            },
            MatchDecision::Match,
        )
    } else {
        (
            MatchChoice {
                session: Some(false),
                ..choice
            },
            MatchDecision::LeaveAlone(LeaveAlone::Declined),
        )
    }
}

/// The mode to ask the virtual display for: the viewer's, so the game is
/// rendered at the size and rate the viewer will show.
#[must_use]
pub fn requested_mode(viewer: ScreenMode) -> ScreenMode {
    viewer
}

/// Where the choice lives between runs.
///
/// Beside the device identity and the saved topology, so it is per-user and
/// writable without elevation.
#[derive(Debug, Clone)]
pub struct MatchChoiceStore {
    path: std::path::PathBuf,
}

impl MatchChoiceStore {
    #[must_use]
    pub fn new(path: impl Into<std::path::PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// `%LOCALAPPDATA%\OynaData\match_screen.json`.
    #[must_use]
    pub fn default_path() -> std::path::PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from);
        base.join("OynaData").join("match_screen.json")
    }

    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// The saved choice, or the default when there is none.
    ///
    /// A file that will not parse is treated as no file: a person whose
    /// settings file was damaged gets the default, not a host that will not
    /// start.
    #[must_use]
    pub fn load(&self) -> MatchChoice {
        match std::fs::read_to_string(&self.path) {
            Ok(json) => match serde_json::from_str(&json) {
                Ok(choice) => choice,
                Err(error) => {
                    tracing::warn!(
                        %error,
                        path = %self.path.display(),
                        "the saved screen-matching choice is unreadable; using the default"
                    );
                    MatchChoice::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => MatchChoice::default(),
            Err(error) => {
                tracing::warn!(
                    %error,
                    path = %self.path.display(),
                    "the saved screen-matching choice could not be read; using the default"
                );
                MatchChoice::default()
            }
        }
    }

    pub fn save(&self, choice: &MatchChoice) -> Result<(), String> {
        let json = serde_json::to_string_pretty(choice)
            .map_err(|error| format!("serialise the screen-matching choice: {error}"))?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create {}: {error}", parent.display()))?;
        }
        std::fs::write(&self.path, json)
            .map_err(|error| format!("write {}: {error}", self.path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 60 Hz 1440p PC screen, which is the case matching exists for.
    fn slow_host() -> ScreenMode {
        ScreenMode::new(2560, 1440, 60_000)
    }

    /// A 120 Hz iPad.
    fn fast_viewer() -> ScreenMode {
        ScreenMode::new(2732, 2048, 120_000)
    }

    fn never_asked() -> MatchChoice {
        MatchChoice::default()
    }

    fn confirmed() -> MatchChoice {
        MatchChoice {
            confirmed: true,
            ..MatchChoice::default()
        }
    }

    #[test]
    fn a_faster_viewer_is_matched_by_default() {
        assert_eq!(
            decide(never_asked(), fast_viewer(), slow_host(), true),
            MatchDecision::Ask,
            "the default is on, and the first time it asks"
        );
        assert_eq!(
            decide(confirmed(), fast_viewer(), slow_host(), true),
            MatchDecision::Match,
            "once the person has been told, it just happens"
        );
    }

    #[test]
    fn a_pc_display_that_is_already_fast_enough_is_left_alone() {
        let fast_host = ScreenMode::new(2560, 1440, 300_002);
        let slow_viewer = ScreenMode::new(1920, 1080, 60_000);

        assert_eq!(
            decide(confirmed(), slow_viewer, fast_host, true),
            MatchDecision::LeaveAlone(LeaveAlone::AlreadyFastEnough),
            "blanking the screen to gain nothing is not worth it"
        );
    }

    #[test]
    fn a_pc_display_at_exactly_the_viewers_rate_is_left_alone() {
        let host = ScreenMode::new(2560, 1440, 120_000);
        let viewer = ScreenMode::new(2732, 2048, 120_000);

        assert_eq!(
            decide(confirmed(), viewer, host, true),
            MatchDecision::LeaveAlone(LeaveAlone::AlreadyFastEnough),
            "the same rate is not a gain, whatever the size"
        );
    }

    #[test]
    fn the_switch_being_off_wins_over_the_default() {
        let choice = MatchChoice {
            enabled: Some(false),
            confirmed: true,
            ..MatchChoice::default()
        };

        assert_eq!(
            decide(choice, fast_viewer(), slow_host(), true),
            MatchDecision::LeaveAlone(LeaveAlone::SwitchedOff)
        );
    }

    #[test]
    fn the_session_override_wins_over_the_persistent_setting() {
        let off_but_on_for_this_session = MatchChoice {
            enabled: Some(false),
            session: Some(true),
            confirmed: true,
        };
        assert_eq!(
            decide(
                off_but_on_for_this_session,
                fast_viewer(),
                slow_host(),
                true
            ),
            MatchDecision::Match,
            "someone may want it for one game and not another"
        );

        let on_but_off_for_this_session = MatchChoice {
            enabled: Some(true),
            session: Some(false),
            confirmed: true,
        };
        assert_eq!(
            decide(
                on_but_off_for_this_session,
                fast_viewer(),
                slow_host(),
                true
            ),
            MatchDecision::LeaveAlone(LeaveAlone::SwitchedOff)
        );
    }

    #[test]
    fn a_missing_driver_hides_the_option_rather_than_asking() {
        assert_eq!(
            decide(confirmed(), fast_viewer(), slow_host(), false),
            MatchDecision::LeaveAlone(LeaveAlone::NoDriver),
            "there is nothing to match with, so there is nothing to ask"
        );
    }

    #[test]
    fn a_missing_driver_wins_over_the_switch_being_on() {
        let choice = MatchChoice {
            enabled: Some(true),
            confirmed: true,
            session: None,
        };
        assert_eq!(
            decide(choice, fast_viewer(), slow_host(), false),
            MatchDecision::LeaveAlone(LeaveAlone::NoDriver)
        );
    }

    #[test]
    fn agreeing_remembers_the_answer() {
        let (choice, decision) = after_asking(never_asked(), true);

        assert!(choice.confirmed, "the question is not asked again");
        assert_eq!(decision, MatchDecision::Match);
        assert_eq!(
            decide(choice, fast_viewer(), slow_host(), true),
            MatchDecision::Match,
            "the next session does not ask"
        );
    }

    #[test]
    fn declining_turns_the_switch_off_for_that_session_only() {
        let (choice, decision) = after_asking(never_asked(), false);

        assert_eq!(decision, MatchDecision::LeaveAlone(LeaveAlone::Declined));
        assert_eq!(
            choice.session,
            Some(false),
            "the screen is left alone for this session"
        );
        assert!(
            !choice.confirmed,
            "declining is not the same as being told; the next session asks again"
        );
        assert_eq!(
            decide(choice, fast_viewer(), slow_host(), true),
            MatchDecision::LeaveAlone(LeaveAlone::SwitchedOff),
            "and it stays off for the rest of this session"
        );
    }

    #[test]
    fn declining_does_not_change_the_persistent_setting() {
        let choice = MatchChoice {
            enabled: Some(true),
            ..MatchChoice::default()
        };
        let (after, _) = after_asking(choice, false);

        assert_eq!(
            after.enabled,
            Some(true),
            "the persistent setting is the person's, not the session's"
        );
    }

    #[test]
    fn every_reason_has_a_sentence() {
        for reason in [
            LeaveAlone::SwitchedOff,
            LeaveAlone::Declined,
            LeaveAlone::AlreadyFastEnough,
            LeaveAlone::NoDriver,
        ] {
            let sentence = reason.explanation();
            assert!(!sentence.is_empty(), "{reason:?} has no explanation");
            assert!(
                sentence.chars().next().is_some_and(char::is_uppercase),
                "{reason:?} does not read as a sentence: {sentence}"
            );
        }
    }

    #[test]
    fn a_rate_is_shown_the_way_a_person_says_it() {
        assert_eq!(
            ScreenMode::new(2560, 1440, 120_000).to_string(),
            "2560x1440 at 120 Hz"
        );
        assert_eq!(
            ScreenMode::new(1920, 1080, 59_940).to_string(),
            "1920x1080 at 59.94 Hz"
        );
    }

    #[test]
    fn a_mode_is_parsed_from_the_way_a_person_writes_it() {
        assert_eq!(
            parse_mode("2732x2048@120"),
            Some(ScreenMode::new(2732, 2048, 120_000))
        );
        assert_eq!(
            parse_mode("1920x1080@59.94"),
            Some(ScreenMode::new(1920, 1080, 59_940)),
            "a fractional rate is a real mode, not a rounding error"
        );
        assert_eq!(
            parse_mode(" 2560 x 1440 @ 300.002 "),
            Some(ScreenMode::new(2560, 1440, 300_002)),
            "spaces around the parts are forgiven"
        );
    }

    #[test]
    fn a_mode_that_is_not_a_mode_is_refused() {
        for text in [
            "",
            "2560x1440",
            "2560x1440@",
            "x1440@120",
            "2560x@120",
            "0x1440@120",
            "2560x0@120",
            "2560x1440@0",
            "2560x1440@-60",
            "2560x1440@5000",
            "2560x1440@fast",
            "2560*1440@120",
            "2560x1440@120.0001",
            "2560x1440@120.0.0",
        ] {
            assert_eq!(parse_mode(text), None, "{text:?} is not a mode");
        }
    }

    #[test]
    fn the_virtual_display_is_asked_for_the_viewers_mode() {
        assert_eq!(requested_mode(fast_viewer()), fast_viewer());
    }

    #[test]
    fn the_choice_round_trips_through_json() {
        let choice = MatchChoice {
            enabled: Some(true),
            session: Some(false),
            confirmed: true,
        };
        let json = serde_json::to_string(&choice).expect("the choice serialises");
        assert_eq!(
            serde_json::from_str::<MatchChoice>(&json).expect("the choice parses"),
            choice
        );
    }

    fn store() -> (tempfile::TempDir, MatchChoiceStore) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = MatchChoiceStore::new(directory.path().join("match_screen.json"));
        (directory, store)
    }

    #[test]
    fn the_choice_round_trips_through_the_file() {
        let (_directory, store) = store();
        let choice = MatchChoice {
            enabled: Some(true),
            session: Some(false),
            confirmed: true,
        };

        store.save(&choice).expect("the choice is written");
        assert_eq!(store.load(), choice);
    }

    #[test]
    fn a_missing_file_is_the_default() {
        let (_directory, store) = store();
        assert_eq!(store.load(), MatchChoice::default());
    }

    #[test]
    fn a_damaged_file_is_the_default_rather_than_a_failure() {
        let (_directory, store) = store();
        std::fs::write(store.path(), "{ not json").expect("the file is written");

        assert_eq!(
            store.load(),
            MatchChoice::default(),
            "a damaged settings file must not stop the host"
        );
    }

    #[test]
    fn an_untouched_setting_is_not_the_same_as_off() {
        assert_eq!(never_asked().wanted(), None);
        assert_eq!(
            MatchChoice {
                enabled: Some(false),
                ..MatchChoice::default()
            }
            .wanted(),
            Some(false)
        );
    }
}
