//! Input packets a viewer sends: pointer, wheel, relative motion and keys.
//!
//! The wire encoders live in `oyna_protocol`; this module only gives the shell
//! a typed event instead of six loose numbers. Keysyms are the host's
//! vocabulary (X11 keysym values); mapping a native key event to a keysym is
//! the shell's job, as it is for the Tauri webview today.

use oyna_protocol::MouseAction;
use oyna_protocol::input_udp::InputEvent;

/// Coordinates of the session's hello display stream.
///
/// Per-stream input routing is plan 16 MD3; until then every event names
/// stream 0, which is the display the session's video shows.
pub(crate) const INPUT_STREAM: u8 = 0;

/// One shell input event on its way to the host.
///
/// The session turns this into either the legacy OYN1 type 4/5 packets or the
/// sequenced `InputEvent`s of plan 10, depending on whether the host offered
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
                // Relative motion (the pointer-locked gaming path) has no
                // `InputEvent` kind in the plan; it stays on OYN1 type 4.
                MouseAction::Relative => Vec::new(),
            },
        }
    }

    /// The legacy OYN1 packet for this request (type 4 or type 5).
    pub(crate) fn legacy_packet(self) -> Vec<u8> {
        match self {
            Self::Pointer(event) => event.packet(),
            Self::Key { down, keysym } => key_packet(down, keysym),
        }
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
}
