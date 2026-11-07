//! Whether the presenter may present with tearing (plan 08 M3).
//!
//! Variable refresh rate is not something an app implements: adaptive sync is a
//! panel and GPU-driver feature, and the panel follows whatever the app
//! presents. What an app can do is stop the desktop compositor from imposing a
//! fixed cadence, which on Windows means a flip-model swap chain created with
//! `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING` and presented with
//! `DXGI_PRESENT_ALLOW_TEARING` at `SyncInterval = 0`. G-Sync and FreeSync then
//! follow our presents instead of the other way round.
//!
//! Three things have to be true, and each one is a real failure mode:
//!
//! - **The person allows it.** A torn frame is visible, and some people would
//!   rather have a clean picture than a fast one. The plan says the switch is
//!   theirs.
//! - **The window is full screen.** In a composed window DWM presents at its own
//!   cadence, so the panel follows DWM and tearing does nothing. It is not an
//!   error, it is just pointless, and asking for it would make the setting look
//!   broken.
//! - **The session is in game mode.** A desktop with tearing looks broken:
//!   scrolling text shears. Desk mode keeps vsync.
//!
//! The rule lives here, off the Windows-only path, so it can be tested on a Mac.

/// Why tearing is not allowed, for the UI to say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TearingRefusal {
    /// The person turned it off.
    PersonOff,
    /// The window is not full screen, so the compositor owns the cadence.
    Windowed,
    /// Desk mode keeps vsync.
    DeskMode,
}

impl TearingRefusal {
    /// A short sentence for the settings row.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self {
            Self::PersonOff => "Tearing is off.",
            Self::Windowed => "Tearing needs full screen.",
            Self::DeskMode => "Tearing is a game-mode setting.",
        }
    }
}

/// Whether the presenter should ask DXGI for tearing presents.
///
/// # Errors
///
/// The first condition that is not met, so the settings row can say why.
pub fn tearing_decision(
    game: bool,
    fullscreen: bool,
    person_enabled: bool,
) -> Result<(), TearingRefusal> {
    if !person_enabled {
        return Err(TearingRefusal::PersonOff);
    }
    if !fullscreen {
        return Err(TearingRefusal::Windowed);
    }
    if !game {
        return Err(TearingRefusal::DeskMode);
    }
    Ok(())
}

/// [`tearing_decision`] as a plain yes or no.
#[must_use]
pub fn tearing_allowed(game: bool, fullscreen: bool, person_enabled: bool) -> bool {
    tearing_decision(game, fullscreen, person_enabled).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mode_full_screen_with_the_switch_on_tears() {
        assert!(tearing_allowed(true, true, true));
        assert_eq!(tearing_decision(true, true, true), Ok(()));
    }

    #[test]
    fn the_person_can_turn_it_off() {
        assert!(!tearing_allowed(true, true, false));
        assert_eq!(
            tearing_decision(true, true, false),
            Err(TearingRefusal::PersonOff)
        );
    }

    #[test]
    fn a_windowed_session_does_not_tear() {
        // DWM presents at its own cadence, so the panel would follow DWM and
        // the setting would look broken.
        assert!(!tearing_allowed(true, false, true));
        assert_eq!(
            tearing_decision(true, false, true),
            Err(TearingRefusal::Windowed)
        );
    }

    #[test]
    fn desk_mode_keeps_vsync() {
        assert!(!tearing_allowed(false, true, true));
        assert_eq!(
            tearing_decision(false, true, true),
            Err(TearingRefusal::DeskMode)
        );
    }

    #[test]
    fn the_persons_choice_is_reported_before_the_window_state() {
        // A person who turned it off should not be told to go full screen.
        assert_eq!(
            tearing_decision(true, false, false),
            Err(TearingRefusal::PersonOff)
        );
    }

    #[test]
    fn every_refusal_has_a_sentence() {
        for refusal in [
            TearingRefusal::PersonOff,
            TearingRefusal::Windowed,
            TearingRefusal::DeskMode,
        ] {
            assert_ne!(refusal.reason(), "");
        }
    }
}
