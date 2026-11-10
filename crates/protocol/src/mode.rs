//! Desk / Game session mode (Phase 3 plan 02).
//!
//! One session-wide state that both ends always agree on. The host and the
//! viewer each keep a [`ModePolicy`] and feed it the same events, so the rule
//! table lives here once instead of being reimplemented per app.
//!
//! Rules (from the plan):
//!
//! - A `Manual` choice pins the mode for the session. Automatic sources are
//!   then recorded but never move the mode, until the viewer clears the pin
//!   ("Auto").
//! - The two automatic sources are the viewer's first attached pad
//!   (`ControllerConnected`) and a full-screen game in front on the host
//!   (`HostFullscreen`).
//! - Entering game mode is immediate. Leaving it happens only when **both**
//!   automatic sources have been gone for [`AUTO_OFF_AFTER_MS`], so a game that
//!   briefly drops out of full screen does not flap the session.
//! - The host confirms with the same command, so both ends switch on the same
//!   frame boundary.
//!
//! The policy is sans-IO: every method takes `now_ms` from the caller's clock,
//! which is what makes the ten-second rule testable without sleeping.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::control::{CONTROL_SET_MODE, ControlEvent};
use crate::header::PacketType;

/// How long both automatic sources must be gone before the session leaves game
/// mode.
pub const AUTO_OFF_AFTER_MS: u64 = 10_000;

/// The session-wide mode.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SessionMode {
    /// Ordinary desktop streaming: the person's own settings.
    #[default]
    Desk = 0,
    /// Game mode: latency-first settings, relative input, pads.
    Game = 1,
}

impl SessionMode {
    /// Wire byte for this mode.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown modes.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Desk),
            1 => Some(Self::Game),
            _ => None,
        }
    }
}

/// Why the mode is what it is.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModeSource {
    /// A person chose it; this pins the mode.
    Manual = 0,
    /// The viewer's first pad attached (or its last one went away).
    ControllerConnected = 1,
    /// A full-screen game is in front on the host (P5).
    HostFullscreen = 2,
    /// The ten-second rule decided, with no source present.
    ///
    /// Leaving game mode automatically has no source to name, so it needs its
    /// own value: sending it as [`ModeSource::Manual`] would pin the mode on the
    /// other end and stop the next pad from entering game mode again.
    Auto = 3,
}

impl ModeSource {
    /// Wire byte for this source.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown sources.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Manual),
            1 => Some(Self::ControllerConnected),
            2 => Some(Self::HostFullscreen),
            3 => Some(Self::Auto),
            _ => None,
        }
    }

    /// Whether this source is automatic (and therefore subject to the pin).
    #[must_use]
    pub const fn is_automatic(self) -> bool {
        !matches!(self, Self::Manual)
    }
}

/// One `SET_MODE` control command (control 28).
///
/// Either side may send it. The body is `mode u8, source u8`; on the wire it
/// rides the ordinary five-byte `control` payload with the two bytes packed
/// into the value, so no new control shape is needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetMode {
    /// The mode being asked for.
    pub mode: SessionMode,
    /// Why.
    pub source: ModeSource,
}

impl SetMode {
    /// Payload length in bytes.
    pub const LEN: usize = 2;

    /// Encodes the two-byte body.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        alloc::vec![self.mode.wire_id(), self.source.wire_id()]
    }

    /// Decodes the two-byte body.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::PayloadLengthMismatch`] for a wrong length, and
    /// [`ProtocolError::InvalidPayload`] for an unknown mode or source.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        let mode = SessionMode::from_wire(payload[0]).ok_or(ProtocolError::InvalidPayload {
            kind: "setMode mode",
        })?;
        let source = ModeSource::from_wire(payload[1]).ok_or(ProtocolError::InvalidPayload {
            kind: "setMode source",
        })?;
        Ok(Self { mode, source })
    }

    /// The `control` event that carries this command.
    #[must_use]
    pub fn to_control(self) -> ControlEvent {
        ControlEvent {
            command: CONTROL_SET_MODE,
            value: u32::from(self.mode.wire_id()) | (u32::from(self.source.wire_id()) << 8),
        }
    }

    /// Reads a `SET_MODE` out of a decoded control event.
    ///
    /// Returns `None` for any other command, and for a `SET_MODE` whose mode or
    /// source byte this build does not know: an unknown value is ignored rather
    /// than guessed at.
    #[must_use]
    pub fn from_control(event: &ControlEvent) -> Option<Self> {
        if event.command != CONTROL_SET_MODE {
            return None;
        }
        let mode = SessionMode::from_wire((event.value & 0xff) as u8)?;
        let source = ModeSource::from_wire(((event.value >> 8) & 0xff) as u8)?;
        Some(Self { mode, source })
    }

    /// The complete OYN1 `control` packet.
    #[must_use]
    pub fn packet(self) -> Vec<u8> {
        crate::header::packet(
            PacketType::Control.wire_id(),
            0,
            &self.to_control().encode(),
        )
    }
}

/// The host's `game` capabilities object.
///
/// Present only on a host that can offer game mode (the Windows host, G1).
/// Without it a viewer hides the Desk/Game switch and never sends `SET_MODE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameCapability {
    /// Protocol version.
    pub version: u8,
}

impl GameCapability {
    /// The object a host that offers game mode sends.
    #[must_use]
    pub const fn current() -> Self {
        Self { version: 1 }
    }

    /// The JSON object.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({ "version": self.version })
    }
}

/// The shared Desk/Game rule table.
///
/// Both ends keep one of these and feed it the same events, so they cannot
/// disagree about what the mode should be. Every method returns the mode to
/// confirm when it changed, and `None` when nothing moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModePolicy {
    mode: SessionMode,
    /// A person chose the mode; automatic sources are recorded but ignored.
    pinned: bool,
    /// The viewer has at least one pad attached.
    controller: bool,
    /// A full-screen game is in front on the host.
    fullscreen: bool,
    /// When the last automatic source went away, while in game mode.
    auto_off_since: Option<u64>,
}

impl ModePolicy {
    /// A fresh policy: desk mode, no pin, no automatic source.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: SessionMode::Desk,
            pinned: false,
            controller: false,
            fullscreen: false,
            auto_off_since: None,
        }
    }

    /// The current mode.
    #[must_use]
    pub const fn mode(&self) -> SessionMode {
        self.mode
    }

    /// Whether a person pinned the mode.
    #[must_use]
    pub const fn pinned(&self) -> bool {
        self.pinned
    }

    /// Whether the viewer has a pad attached.
    #[must_use]
    pub const fn controller_connected(&self) -> bool {
        self.controller
    }

    /// Whether a full-screen game is in front on the host.
    #[must_use]
    pub const fn host_fullscreen(&self) -> bool {
        self.fullscreen
    }

    /// Applies one `SET_MODE` from either side.
    ///
    /// Returns the mode to confirm when it changed.
    pub fn apply(
        &mut self,
        mode: SessionMode,
        source: ModeSource,
        now_ms: u64,
    ) -> Option<SessionMode> {
        match source {
            ModeSource::Manual => {
                self.pinned = true;
                self.auto_off_since = None;
                self.set(mode)
            }
            ModeSource::ControllerConnected => {
                self.controller = mode == SessionMode::Game;
                self.auto(now_ms)
            }
            ModeSource::HostFullscreen => {
                self.fullscreen = mode == SessionMode::Game;
                self.auto(now_ms)
            }
            ModeSource::Auto => {
                // "Auto": the automatic sources decide again. It names no
                // source, so it sets none, and it clears a pin — that is what
                // the viewer's Auto button sends, and what the ten-second rule
                // echoes when it leaves game mode on its own.
                self.pinned = false;
                self.auto_off_since = None;
                self.set(mode)
            }
        }
    }

    /// Clears a manual pin ("Auto").
    ///
    /// The mode then follows the automatic sources again: game mode at once if
    /// one is present, otherwise the ten-second rule starts from now.
    pub fn clear_pin(&mut self, now_ms: u64) -> Option<SessionMode> {
        if !self.pinned {
            return None;
        }
        self.pinned = false;
        self.auto(now_ms)
    }

    /// Advances the ten-second rule.
    ///
    /// Returns [`SessionMode::Desk`] when both automatic sources have been gone
    /// long enough. Call it on any timer; calling it more often is harmless.
    pub fn tick(&mut self, now_ms: u64) -> Option<SessionMode> {
        if self.pinned || self.controller || self.fullscreen {
            self.auto_off_since = None;
            return None;
        }
        let since = self.auto_off_since?;
        if now_ms.saturating_sub(since) < AUTO_OFF_AFTER_MS {
            return None;
        }
        self.auto_off_since = None;
        self.set(SessionMode::Desk)
    }

    /// The automatic-source path: enter game mode at once, leave it only after
    /// the ten-second rule.
    fn auto(&mut self, now_ms: u64) -> Option<SessionMode> {
        if self.pinned {
            return None;
        }
        if self.controller || self.fullscreen {
            self.auto_off_since = None;
            return self.set(SessionMode::Game);
        }
        // Both sources are gone. Start the clock, but do not leave yet: a game
        // that drops out of full screen for a moment must not flap the session.
        if self.mode == SessionMode::Game {
            self.auto_off_since.get_or_insert(now_ms);
        }
        None
    }

    fn set(&mut self, mode: SessionMode) -> Option<SessionMode> {
        if self.mode == mode {
            return None;
        }
        self.mode = mode;
        Some(mode)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const GAME: SessionMode = SessionMode::Game;
    const DESK: SessionMode = SessionMode::Desk;
    const MANUAL: ModeSource = ModeSource::Manual;
    const PAD: ModeSource = ModeSource::ControllerConnected;
    const FULL: ModeSource = ModeSource::HostFullscreen;
    const AUTO: ModeSource = ModeSource::Auto;

    #[test]
    fn set_mode_round_trips_and_pins_its_bytes() {
        let command = SetMode {
            mode: GAME,
            source: PAD,
        };
        assert_eq!(command.encode(), alloc::vec![1, 1]);
        assert_eq!(SetMode::decode(&command.encode()).unwrap(), command);
        assert!(SetMode::decode(&[1]).is_err());
        assert!(SetMode::decode(&[1, 1, 0]).is_err());
        assert!(SetMode::decode(&[9, 0]).is_err(), "unknown mode");
        assert!(SetMode::decode(&[0, 9]).is_err(), "unknown source");
    }

    #[test]
    fn set_mode_rides_the_control_payload() {
        let command = SetMode {
            mode: GAME,
            source: FULL,
        };
        let event = command.to_control();
        assert_eq!(event.command, 28);
        assert_eq!(event.value, 0x0201);
        assert_eq!(SetMode::from_control(&event), Some(command));
        // The five-byte control payload decodes back to the same command.
        let payload = event.encode();
        assert_eq!(payload, alloc::vec![28, 0x00, 0x00, 0x02, 0x01]);
        let decoded = ControlEvent::decode(&payload).unwrap();
        assert_eq!(SetMode::from_control(&decoded), Some(command));
        // Another command is not a SET_MODE.
        assert_eq!(
            SetMode::from_control(&ControlEvent {
                command: 3,
                value: 0x0201
            }),
            None
        );
        // An unknown mode byte is ignored, not guessed at.
        assert_eq!(
            SetMode::from_control(&ControlEvent {
                command: 28,
                value: 0x0009
            }),
            None
        );
        assert_eq!(command.packet()[4], 6, "a control packet");
    }

    #[test]
    fn a_manual_choice_pins_the_mode() {
        let mut policy = ModePolicy::new();
        assert_eq!(policy.mode(), DESK);
        assert_eq!(policy.apply(GAME, MANUAL, 0), Some(GAME));
        assert!(policy.pinned());
        // An automatic source is recorded but does not move the mode.
        assert_eq!(policy.apply(DESK, PAD, 100), None);
        assert_eq!(policy.mode(), GAME);
        assert!(!policy.controller_connected());
        // Nor does its return.
        assert_eq!(policy.apply(GAME, PAD, 200), None);
        assert_eq!(policy.mode(), GAME);
        // A second manual choice still wins.
        assert_eq!(policy.apply(DESK, MANUAL, 300), Some(DESK));
        assert_eq!(policy.mode(), DESK);
    }

    #[test]
    fn a_pad_enters_game_mode_at_once() {
        let mut policy = ModePolicy::new();
        assert_eq!(policy.apply(GAME, PAD, 0), Some(GAME));
        assert_eq!(policy.mode(), GAME);
        assert!(!policy.pinned());
        // A repeat of the same source changes nothing.
        assert_eq!(policy.apply(GAME, PAD, 10), None);
    }

    #[test]
    fn leaving_game_mode_waits_for_both_sources_and_ten_seconds() {
        let mut policy = ModePolicy::new();
        policy.apply(GAME, PAD, 0);
        policy.apply(GAME, FULL, 0);
        assert_eq!(policy.mode(), GAME);

        // The pad goes away but the game is still full screen.
        assert_eq!(policy.apply(DESK, PAD, 1_000), None);
        assert_eq!(policy.tick(20_000), None, "one source is still present");
        assert_eq!(policy.mode(), GAME);

        // The game leaves full screen too: the clock starts now.
        assert_eq!(policy.apply(DESK, FULL, 21_000), None);
        assert_eq!(policy.mode(), GAME, "not yet");
        assert_eq!(policy.tick(30_999), None, "one millisecond short");
        assert_eq!(policy.tick(31_000), Some(DESK));
        assert_eq!(policy.mode(), DESK);
    }

    #[test]
    fn a_source_that_returns_cancels_the_ten_second_rule() {
        let mut policy = ModePolicy::new();
        policy.apply(GAME, PAD, 0);
        policy.apply(DESK, PAD, 1_000);
        assert_eq!(policy.tick(5_000), None);
        // The pad comes back before the ten seconds are up.
        assert_eq!(policy.apply(GAME, PAD, 6_000), None, "already in game mode");
        assert_eq!(policy.tick(20_000), None, "the clock was cancelled");
        assert_eq!(policy.mode(), GAME);
    }

    #[test]
    fn clearing_the_pin_follows_the_sources_again() {
        let mut policy = ModePolicy::new();
        // A person pins desk mode while a pad is attached.
        policy.apply(GAME, PAD, 0);
        policy.apply(DESK, MANUAL, 100);
        assert_eq!(policy.mode(), DESK);
        assert!(policy.pinned());
        // "Auto" hands control back: the pad is still there, so game mode.
        assert_eq!(policy.clear_pin(200), Some(GAME));
        assert_eq!(policy.mode(), GAME);
        assert!(!policy.pinned());
        // Clearing an already-clear pin does nothing.
        assert_eq!(policy.clear_pin(300), None);
    }

    #[test]
    fn clearing_the_pin_with_no_source_starts_the_ten_second_rule() {
        let mut policy = ModePolicy::new();
        policy.apply(GAME, MANUAL, 0);
        assert_eq!(policy.clear_pin(1_000), None, "no source, so not yet");
        assert_eq!(policy.mode(), GAME);
        assert_eq!(policy.tick(10_999), None);
        assert_eq!(policy.tick(11_000), Some(DESK));
    }

    #[test]
    fn a_pinned_desk_mode_ignores_the_ten_second_rule() {
        let mut policy = ModePolicy::new();
        policy.apply(DESK, MANUAL, 0);
        assert_eq!(policy.tick(60_000), None);
        assert_eq!(policy.mode(), DESK);
    }

    #[test]
    fn the_host_fullscreen_source_alone_enters_game_mode() {
        let mut policy = ModePolicy::new();
        assert_eq!(policy.apply(GAME, FULL, 0), Some(GAME));
        assert!(policy.host_fullscreen());
        assert!(!policy.controller_connected());
        assert_eq!(policy.apply(DESK, FULL, 1_000), None);
        assert_eq!(policy.tick(11_000), Some(DESK));
    }

    #[test]
    fn a_tick_before_any_source_ever_appeared_does_nothing() {
        let mut policy = ModePolicy::new();
        assert_eq!(policy.tick(1_000_000), None);
        assert_eq!(policy.mode(), DESK);
    }

    #[test]
    fn the_ten_second_rule_echoes_itself_without_pinning() {
        let mut policy = ModePolicy::new();
        policy.apply(GAME, PAD, 0);
        policy.apply(DESK, PAD, 1_000);
        assert_eq!(policy.tick(11_000), Some(DESK));
        // The other end echoes the same decision. It must not pin, or the next
        // pad would be ignored for the rest of the session.
        assert_eq!(policy.apply(DESK, AUTO, 11_050), None, "already desk");
        assert!(!policy.pinned());
        assert_eq!(policy.apply(GAME, PAD, 12_000), Some(GAME));
        assert_eq!(policy.mode(), GAME);
    }

    #[test]
    fn an_auto_echo_hands_the_mode_back_to_the_sources() {
        let mut policy = ModePolicy::new();
        policy.apply(DESK, MANUAL, 0);
        assert!(policy.pinned());
        // "Auto" from the other end: the pin is gone and the mode follows.
        assert_eq!(policy.apply(GAME, AUTO, 100), Some(GAME));
        assert!(!policy.pinned());
        assert_eq!(policy.mode(), GAME);
        // And an automatic source works again, which a pin would have blocked.
        assert_eq!(policy.apply(DESK, PAD, 200), None, "the ten-second rule");
        assert_eq!(policy.tick(10_200), Some(DESK));
    }

    #[test]
    fn the_capability_object_has_the_documented_shape() {
        assert_eq!(
            GameCapability::current().json().to_string(),
            r#"{"version":1}"#
        );
    }

    #[test]
    fn mode_and_source_bytes_are_stable() {
        assert_eq!(SessionMode::Desk.wire_id(), 0);
        assert_eq!(SessionMode::Game.wire_id(), 1);
        assert_eq!(ModeSource::Manual.wire_id(), 0);
        assert_eq!(ModeSource::ControllerConnected.wire_id(), 1);
        assert_eq!(ModeSource::HostFullscreen.wire_id(), 2);
        assert_eq!(ModeSource::Auto.wire_id(), 3);
        assert!(!ModeSource::Manual.is_automatic());
        assert!(ModeSource::ControllerConnected.is_automatic());
        assert!(ModeSource::HostFullscreen.is_automatic());
        assert!(ModeSource::Auto.is_automatic());
        assert_eq!(ModeSource::from_wire(3), Some(ModeSource::Auto));
        assert_eq!(ModeSource::from_wire(4), None);
        assert_eq!(SessionMode::default(), SessionMode::Desk);
    }
}
