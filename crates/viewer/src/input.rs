//! Input packets a viewer sends: pointer, wheel, relative motion and keys.
//!
//! The wire encoders live in `oyna_protocol`; this module only gives the shell
//! a typed event instead of six loose numbers. Keysyms are the host's
//! vocabulary (X11 keysym values); mapping a native key event to a keysym is
//! the shell's job, as it is for the Tauri webview today.

use oyna_protocol::MouseAction;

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
