//! Input packets a viewer sends: pointer, wheel, relative motion, keys and
//! gamepads.
//!
//! The wire encoders live in `oyna_protocol`; this module only gives the shell
//! a typed event instead of six loose numbers. Keysyms are the host's
//! vocabulary (X11 keysym values); mapping a native key event to a keysym is
//! the shell's job, as it is for the Tauri webview today.

use oyna_protocol::MouseAction;
use oyna_protocol::gamepad::GamepadState;
use oyna_protocol::input_udp::InputEvent;

/// Coordinates of the session's hello display stream.
///
/// Per-stream input routing is plan 16 MD3; until then every event names
/// stream 0, which is the display the session's video shows.
pub(crate) const INPUT_STREAM: u8 = 0;

/// One shell input event on its way to the host.
///
/// The session turns this into either the legacy OYN1 type 4/5/16 packets or
/// the sequenced `InputEvent`s of plan 10, depending on whether the host offered
/// `udpInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InputRequest {
    /// A pointer event, already in the host's input space.
    Pointer(PointerEvent),
    /// A key press or release by X11 keysym.
    Key {
        /// True for press.
        down: bool,
        /// X11 keysym.
        keysym: u32,
    },
    /// Pointer-locked motion as a running total (Phase 3 plan 03).
    ///
    /// The totals are counted by [`RelativeTotals`] where the shell's event is
    /// accepted, not where it is queued, so a full queue loses no motion: the
    /// next event carries the newer total.
    Relative {
        /// Wrapping total of horizontal motion since the link started.
        total_dx: i32,
        /// Wrapping total of vertical motion since the link started.
        total_dy: i32,
        /// Mouse button mask at the time of the move.
        buttons: u8,
    },
    /// One complete pad snapshot (Phase 3 plan 03).
    Gamepad(GamepadState),
}

impl InputRequest {
    /// The sequenced wire events this request becomes, in order.
    ///
    /// The second value says whether the event is a bare pointer move, whose
    /// coordinates the redundancy window may replace with the newest ones:
    /// positions are idempotent, button and scroll events are not.
    ///
    /// A button press or release is one `pointer` event carrying the new button
    /// mask and the position it happened at, which is what the host's injector
    /// takes. A scroll is the pointer position (only when it moved) followed by
    /// the deltas.
    ///
    /// [`InputRequest::Relative`] and [`InputRequest::Gamepad`] are sequenced by
    /// [`crate::input_udp::InputQueue`] itself, because their replacement rule
    /// is per stream and per pad rather than "the newest position".
    pub(crate) fn wire(self) -> Vec<(InputEvent, bool)> {
        match self {
            Self::Key { down, keysym } => vec![(
                InputEvent::Key {
                    keysym,
                    // Layout sync (plan 06) is not built yet, so the keysym is
                    // the only key vocabulary both ends share.
                    hid_usage: 0,
                    down,
                },
                false,
            )],
            // Sequenced by `InputQueue` itself, which owns their replacement
            // rule (newest total per stream, newest snapshot per pad).
            Self::Relative { .. } | Self::Gamepad(_) => Vec::new(),
            Self::Pointer(event) => match event.action {
                MouseAction::Move => vec![(pointer(event), true)],
                MouseAction::Down | MouseAction::Up => vec![(pointer(event), false)],
                MouseAction::Scroll => vec![
                    (pointer(event), false),
                    (
                        InputEvent::Scroll {
                            stream_id: INPUT_STREAM,
                            dx: event.scroll_x,
                            dy: event.scroll_y,
                            // The viewer's API cannot tell a wheel notch from a
                            // trackpad; the host ignores the flag today.
                            precise: false,
                        },
                        false,
                    ),
                ],
                // Relative motion is a running total on the sequenced path and
                // a signed delta on the legacy one; the session decides which
                // before it queues anything.
                MouseAction::Relative => Vec::new(),
            },
        }
    }

    /// The legacy OYN1 packet for this request, for a fallback or a host
    /// without `udpInput`.
    ///
    /// `None` for [`InputRequest::Relative`]: the legacy path carries deltas
    /// and this request carries totals, so the session sends the delta itself
    /// once the sequenced path is gone. Sending a total as a delta would apply
    /// the whole session's motion again.
    pub(crate) fn legacy_packet(self) -> Option<Vec<u8>> {
        match self {
            Self::Pointer(event) => Some(event.packet()),
            Self::Key { down, keysym } => Some(key_packet(down, keysym)),
            Self::Gamepad(state) => Some(legacy_gamepad_packet(&state)),
            Self::Relative { .. } => None,
        }
    }
}

/// The legacy 13-byte `gamepad` frame for a snapshot.
///
/// The old message has 8-bit triggers and 16-bit buttons, so a snapshot loses
/// the Guide, Share and paddle bits and the trigger resolution. It exists for a
/// viewer whose UDP path is blocked and for a host that never offered
/// `udpInput` version 2.
fn legacy_gamepad_packet(state: &GamepadState) -> Vec<u8> {
    let event = oyna_protocol::GamepadEvent {
        id: state.pad,
        buttons: u16::try_from(state.buttons & 0xFFFF).unwrap_or(u16::MAX),
        // 0..=65535 back to 0..=255, the inverse of the host's `* 257`.
        left_trigger: u8::try_from(state.left_trigger / 257).unwrap_or(u8::MAX),
        right_trigger: u8::try_from(state.right_trigger / 257).unwrap_or(u8::MAX),
        left_stick_x: state.left_stick_x,
        left_stick_y: state.left_stick_y,
        right_stick_x: state.right_stick_x,
        right_stick_y: state.right_stick_y,
    };
    oyna_protocol::gamepad_packet(&event)
}

/// The smallest pointer sensitivity a shell may set.
///
/// Zero would make the mouse dead with no way back except a settings reset.
pub const MIN_POINTER_SENSITIVITY: f32 = 0.1;
/// The largest pointer sensitivity a shell may set.
///
/// Ten is already a screen width per report on a high-DPI mouse; beyond that a
/// single report becomes a violent jump.
pub const MAX_POINTER_SENSITIVITY: f32 = 10.0;

/// Clamps a shell's sensitivity to the range this crate accepts.
///
/// A value that is not finite becomes 1.0 rather than poisoning the totals with
/// a NaN, which would make every later report zero.
#[must_use]
pub fn clamp_pointer_sensitivity(sensitivity: f32) -> f32 {
    if sensitivity.is_finite() {
        sensitivity.clamp(MIN_POINTER_SENSITIVITY, MAX_POINTER_SENSITIVITY)
    } else {
        1.0
    }
}

/// Running totals for pointer-locked motion (Phase 3 plan 03 and 07 M1).
///
/// The sequenced path carries totals and the host injects `total − last
/// applied`, so a lost datagram loses no motion. The counter starts at zero
/// with the link, which is also where the host's per-stream total starts.
///
/// The sensitivity multiplier is applied here rather than by the shell, so both
/// paths scale the same way and the sub-pixel remainder is carried: at 0.5, two
/// reports of one pixel are 0 px then 1 px, not 0 px twice.
#[derive(Debug)]
pub(crate) struct RelativeTotals {
    total: (i32, i32),
    /// Motion below one pixel, carried to the next report.
    remainder: (f32, f32),
    sensitivity: f32,
}

impl Default for RelativeTotals {
    fn default() -> Self {
        Self {
            total: (0, 0),
            remainder: (0.0, 0.0),
            sensitivity: 1.0,
        }
    }
}

impl RelativeTotals {
    /// Sets the multiplier applied to every delta.
    ///
    /// Clamped to [`MIN_POINTER_SENSITIVITY`]..=[`MAX_POINTER_SENSITIVITY`]; a
    /// value that is not finite is treated as 1.0 rather than poisoning the
    /// totals with a NaN.
    pub(crate) fn set_sensitivity(&mut self, sensitivity: f32) {
        self.sensitivity = clamp_pointer_sensitivity(sensitivity);
    }

    /// The multiplier in force.
    #[cfg(test)]
    #[must_use]
    pub(crate) const fn sensitivity(&self) -> f32 {
        self.sensitivity
    }

    /// Adds one delta and returns the new totals and the motion this report
    /// contributed.
    ///
    /// The contribution is the scaled delta with the remainder carried, which
    /// is what the legacy path sends as a signed delta; the totals are what the
    /// sequenced path sends.
    pub(crate) fn add(&mut self, dx: i16, dy: i16) -> ((i32, i32), (i16, i16)) {
        let step = self.scale(dx, dy);
        self.total.0 = self.total.0.wrapping_add(i32::from(step.0));
        self.total.1 = self.total.1.wrapping_add(i32::from(step.1));
        (self.total, step)
    }

    /// The totals as they stand.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn totals(&self) -> (i32, i32) {
        self.total
    }

    /// Scales one report, carrying the fraction to the next one.
    fn scale(&mut self, dx: i16, dy: i16) -> (i16, i16) {
        if (self.sensitivity - 1.0).abs() < f32::EPSILON {
            return (dx, dy);
        }
        let low = f32::from(i16::MIN);
        let high = f32::from(i16::MAX);
        let x = (f32::from(dx) * self.sensitivity + self.remainder.0).clamp(low, high);
        let y = (f32::from(dy) * self.sensitivity + self.remainder.1).clamp(low, high);
        let whole_x = x.trunc();
        let whole_y = y.trunc();
        self.remainder = (x - whole_x, y - whole_y);
        (whole_x as i16, whole_y as i16)
    }
}

fn pointer(event: PointerEvent) -> InputEvent {
    InputEvent::Pointer {
        stream_id: INPUT_STREAM,
        x: event.x,
        y: event.y,
        buttons: event.buttons,
    }
}

/// Whether the pointer should be locked, given what the host's cursor is doing.
///
/// The rule is the same on every shell, so it lives here rather than four times
/// over (Phase 3 plan 07 M6):
///
/// - A manual choice always wins. A person who turned relative mouse on wants it
///   on, and one who turned it off does not want a game to turn it back on.
/// - Otherwise the pointer locks only in game mode, and only while the game has
///   the mouse. Desk mode never locks on its own: the person is pointing at
///   windows, and a locked pointer there is a bug.
///
/// `manual` is the shell's toggle: `Some(true)` on, `Some(false)` off, `None`
/// when the person has not touched it.
#[must_use]
pub const fn auto_relative(captured: bool, mode: crate::SessionMode, manual: Option<bool>) -> bool {
    match manual {
        Some(choice) => choice,
        None => captured && matches!(mode, crate::SessionMode::Game),
    }
}

/// Where a session's input travels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum InputMode {
    /// OYN1 types 4 and 5 on the control connection: the only path before the
    /// host offers `udpInput`, and the fallback when UDP input never answers.
    #[default]
    Tcp,
    /// Sequenced `InputBatch` datagrams on the OYN2 media socket, mirrored on
    /// OYN1 type 28 when the host does not acknowledge them in time.
    Udp,
    /// The host offered `udpInput` and the session has a sealed uplink, but no
    /// datagram was acknowledged within ~300 ms, so input is TCP-only again.
    UdpGivenUp,
}

/// Counters and the mode of the plan 10 input path.
///
/// A shell reads this through [`crate::SessionHandle::input_stats`] to show
/// which path its input is on and to diagnose "typing feels stuck".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputStats {
    /// Where input is going now.
    pub mode: InputMode,
    /// Events that were given a sequence number (zero on the legacy path).
    pub sequenced: u64,
    /// Sealed OYN2 input datagrams sent.
    pub datagrams: u64,
    /// OYN1 type 28 mirror packets sent.
    pub mirrors: u64,
    /// Highest sequence the host acknowledged with no gap, if any.
    pub acked: Option<u32>,
    /// Input datagrams that were typed `InputAck` but failed to authenticate or
    /// decode; dropped, never a session error.
    pub malformed_acks: u64,
    /// Events dropped because the input queue was full or sealing failed.
    pub dropped: u64,
    /// Events still waiting for an acknowledgement or a mirror.
    pub pending: usize,
}

/// One pointer event.
///
/// Absolute events carry video or desktop-point coordinates, whichever
/// [`crate::StreamInfo::input_size`] says the host expects. A relative event
/// (the pointer-locked gaming path) carries signed deltas in `x` and `y`; the
/// host only applies it for a remote session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerEvent {
    /// X in the host's input space, or a signed delta for [`MouseAction::Relative`].
    pub x: u16,
    /// Y in the host's input space, or a signed delta for [`MouseAction::Relative`].
    pub y: u16,
    /// VNC button mask: 1 left, 2 middle, 4 right.
    pub buttons: u8,
    /// What the pointer did.
    pub action: MouseAction,
    /// Horizontal wheel delta.
    pub scroll_x: i16,
    /// Vertical wheel delta.
    pub scroll_y: i16,
}

impl PointerEvent {
    /// A move with no button state of its own.
    #[must_use]
    pub const fn moved(x: u16, y: u16) -> Self {
        Self {
            x,
            y,
            buttons: 0,
            action: MouseAction::Move,
            scroll_x: 0,
            scroll_y: 0,
        }
    }

    /// A press or release at a position.
    #[must_use]
    pub const fn button(x: u16, y: u16, buttons: u8, down: bool) -> Self {
        Self {
            x,
            y,
            buttons,
            action: if down {
                MouseAction::Down
            } else {
                MouseAction::Up
            },
            scroll_x: 0,
            scroll_y: 0,
        }
    }

    /// A wheel event at a position.
    #[must_use]
    pub const fn scroll(x: u16, y: u16, buttons: u8, scroll_x: i16, scroll_y: i16) -> Self {
        Self {
            x,
            y,
            buttons,
            action: MouseAction::Scroll,
            scroll_x,
            scroll_y,
        }
    }

    /// Relative motion for a pointer-locked session.
    #[must_use]
    pub const fn relative(dx: i16, dy: i16, buttons: u8) -> Self {
        Self {
            x: u16::from_ne_bytes(dx.to_ne_bytes()),
            y: u16::from_ne_bytes(dy.to_ne_bytes()),
            buttons,
            action: MouseAction::Relative,
            scroll_x: 0,
            scroll_y: 0,
        }
    }

    /// The button mask to send with the next event.
    #[must_use]
    pub const fn with_buttons(self, buttons: u8) -> Self {
        Self { buttons, ..self }
    }

    /// The signed deltas of a [`MouseAction::Relative`] event.
    ///
    /// [`PointerEvent::relative`] stores them in the unsigned `x`/`y` fields so
    /// one struct carries both spaces; this is the inverse.
    #[must_use]
    pub const fn relative_delta(self) -> (i16, i16) {
        (
            i16::from_ne_bytes(self.x.to_ne_bytes()),
            i16::from_ne_bytes(self.y.to_ne_bytes()),
        )
    }

    pub(crate) fn packet(self) -> Vec<u8> {
        oyna_protocol::mouse_packet(
            self.x,
            self.y,
            self.buttons,
            self.action.wire_id(),
            self.scroll_x,
            self.scroll_y,
        )
    }
}

/// A complete `key` frame.
pub(crate) fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    oyna_protocol::key_packet(down, keysym)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use oyna_protocol::MouseEvent;

    use super::*;

    #[test]
    fn a_game_that_takes_the_mouse_locks_the_pointer_in_game_mode() {
        assert!(auto_relative(true, crate::SessionMode::Game, None));
    }

    #[test]
    fn desk_mode_never_locks_on_its_own() {
        assert!(
            !auto_relative(true, crate::SessionMode::Desk, None),
            "the person is pointing at windows, and a locked pointer there is a bug"
        );
    }

    #[test]
    fn a_game_that_gave_the_mouse_back_unlocks() {
        assert!(!auto_relative(false, crate::SessionMode::Game, None));
    }

    #[test]
    fn a_manual_choice_beats_the_game() {
        assert!(
            auto_relative(false, crate::SessionMode::Game, Some(true)),
            "a person who turned relative mouse on wants it on"
        );
        assert!(
            !auto_relative(true, crate::SessionMode::Game, Some(false)),
            "and one who turned it off does not want a game to turn it back on"
        );
    }

    #[test]
    fn a_move_roundtrips_through_the_protocol_decoder() {
        let event = MouseEvent::decode(&PointerEvent::moved(640, 360).packet()[16..])
            .expect("mouse payload");
        assert_eq!((event.x, event.y), (640, 360));
        assert_eq!(event.action, MouseAction::Move.wire_id());
        assert_eq!(event.buttons, 0);
    }

    #[test]
    fn a_press_carries_the_mask_and_the_action() {
        let event = MouseEvent::decode(&PointerEvent::button(10, 20, 1, true).packet()[16..])
            .expect("mouse payload");
        assert_eq!(event.buttons, 1);
        assert_eq!(event.action, MouseAction::Down.wire_id());
    }

    #[test]
    fn relative_deltas_survive_as_signed_values() {
        let packet = PointerEvent::relative(-4, 7, 0).packet();
        let event = MouseEvent::decode(&packet[16..]).expect("mouse payload");
        assert_eq!(event.action, MouseAction::Relative.wire_id());
        assert_eq!(event.x.cast_signed(), -4);
        assert_eq!(event.y.cast_signed(), 7);
    }

    #[test]
    fn a_wheel_event_carries_both_axes() {
        let event = MouseEvent::decode(&PointerEvent::scroll(1, 2, 0, -120, 240).packet()[16..])
            .expect("mouse payload");
        assert_eq!(event.action, MouseAction::Scroll.wire_id());
        assert_eq!((event.scroll_x, event.scroll_y), (-120, 240));
    }

    #[test]
    fn relative_totals_accumulate_and_wrap() {
        let mut totals = RelativeTotals::default();
        assert_eq!(totals.add(3, -4), ((3, -4), (3, -4)));
        assert_eq!(totals.add(-1, 10), ((2, 6), (-1, 10)));
        assert_eq!(totals.totals(), (2, 6));
        // A total that wraps `i32` still describes the motion: the host applies
        // the wrapping difference.
        totals.add(i16::MAX, 0);
        let before = totals.totals();
        let after = totals.add(i16::MAX, 0).0;
        assert!(after > before);
    }

    #[test]
    fn a_sensitivity_scales_the_totals_and_carries_the_remainder() {
        let mut totals = RelativeTotals::default();
        totals.set_sensitivity(0.5);
        // Half a pixel is not lost: it is carried, so two reports of one pixel
        // are 0 px then 1 px rather than 0 px twice.
        assert_eq!(totals.add(1, 0), ((0, 0), (0, 0)));
        assert_eq!(totals.add(1, 0), ((1, 0), (1, 0)));
        assert_eq!(totals.add(1, 0), ((1, 0), (0, 0)));
        assert_eq!(totals.add(1, 0), ((2, 0), (1, 0)));
        assert_eq!(totals.totals(), (2, 0));
        // And the remainder is per axis, so a diagonal does not borrow from the
        // other axis.
        assert_eq!(totals.add(1, 1), ((2, 0), (0, 0)));
        assert_eq!(totals.add(1, 1), ((3, 1), (1, 1)));
    }

    #[test]
    fn a_sensitivity_above_one_multiplies_each_report() {
        let mut totals = RelativeTotals::default();
        totals.set_sensitivity(2.5);
        assert_eq!(totals.add(4, -4), ((10, -10), (10, -10)));
        assert_eq!(totals.add(1, 1), ((12, -8), (2, 2)));
    }

    #[test]
    fn a_sensitivity_is_clamped_and_a_nan_is_ignored() {
        let mut totals = RelativeTotals::default();
        totals.set_sensitivity(0.0);
        assert_eq!(totals.sensitivity(), MIN_POINTER_SENSITIVITY);
        totals.set_sensitivity(1_000.0);
        assert_eq!(totals.sensitivity(), MAX_POINTER_SENSITIVITY);
        totals.set_sensitivity(f32::NAN);
        assert_eq!(totals.sensitivity(), 1.0);
        // A huge multiplier cannot overflow the signed delta the legacy path
        // sends: the step is clamped, and the total follows the step.
        totals.set_sensitivity(MAX_POINTER_SENSITIVITY);
        let ((total, _), (step, _)) = totals.add(i16::MAX, 0);
        assert_eq!(step, i16::MAX);
        assert_eq!(total, i32::from(i16::MAX));
    }

    #[test]
    fn a_sensitivity_of_one_is_the_identity() {
        let mut totals = RelativeTotals::default();
        assert_eq!(totals.sensitivity(), 1.0);
        assert_eq!(totals.add(-3, 7), ((-3, 7), (-3, 7)));
    }

    #[test]
    fn a_relative_event_roundtrips_its_signed_deltas() {
        let event = PointerEvent::relative(-7, 12, 1);
        assert_eq!(event.relative_delta(), (-7, 12));
        assert_eq!(event.action, MouseAction::Relative);
    }

    #[test]
    fn a_gamepad_snapshot_becomes_the_legacy_thirteen_byte_frame() {
        use oyna_protocol::gamepad::{PAD_A, PAD_GUIDE};
        let state = oyna_protocol::gamepad::GamepadState {
            pad: 1,
            buttons: PAD_A | PAD_GUIDE,
            left_trigger: 65_535,
            right_trigger: 0,
            left_stick_x: -100,
            left_stick_y: 200,
            right_stick_x: 0,
            right_stick_y: 0,
        };
        let packet = InputRequest::Gamepad(state)
            .legacy_packet()
            .expect("legacy frame");
        let event = oyna_protocol::GamepadEvent::decode(&packet[16..]).expect("gamepad payload");
        assert_eq!(event.id, 1);
        assert_eq!(
            event.buttons, PAD_A as u16,
            "the legacy frame has no Guide bit"
        );
        assert_eq!(event.left_trigger, 255);
        assert_eq!(event.left_stick_x, -100);
        assert_eq!(event.left_stick_y, 200);
    }

    #[test]
    fn a_relative_request_has_no_legacy_packet() {
        // The legacy path carries deltas and this request carries totals, so
        // the session sends the delta itself instead of replaying the total.
        assert!(
            InputRequest::Relative {
                total_dx: 40,
                total_dy: -2,
                buttons: 0,
            }
            .legacy_packet()
            .is_none()
        );
    }
}
