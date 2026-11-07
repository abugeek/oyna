//! The viewer's display capability and the control command that carries it
//! (Phase 3 plan 08 M1).
//!
//! Game mode streams at the refresh of the screen showing the session, capped
//! by what the host can produce. The viewer is the only side that knows its own
//! screen, so it sends this; the host answers with `maxFps` in its capabilities
//! document.
//!
//! The whole capability fits in the four-byte value of an ordinary `control`
//! payload, so no new packet shape is needed:
//!
//! ```text
//! bits  0..16  maxHz      the screen's refresh rate
//! bits 16..24  vrrMinHz   the bottom of the variable-rate range, 0 when none
//! bit     24   vrr        the screen can follow our presents
//! ```
//!
//! A viewer that moves to another screen sends it again; the host rebuilds its
//! ladder, which is what keeps a session on a 60 Hz laptop from asking for
//! 120 fps.

use alloc::vec::Vec;

use crate::control::{CONTROL_SET_DISPLAY, ControlEvent};
use crate::header::PacketType;

/// What the screen showing the session can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayCapability {
    /// The screen's refresh rate in hertz.
    pub max_hz: u16,
    /// Whether the screen can follow our presents (G-Sync, FreeSync, ProMotion).
    pub vrr: bool,
    /// The bottom of the variable-rate range in hertz; `0` when there is none.
    pub vrr_min_hz: u16,
}

impl DisplayCapability {
    /// A capability for a screen with no variable refresh.
    #[must_use]
    pub const fn fixed(max_hz: u16) -> Self {
        Self {
            max_hz,
            vrr: false,
            vrr_min_hz: 0,
        }
    }

    /// A capability for a variable-refresh screen.
    #[must_use]
    pub const fn variable(max_hz: u16, vrr_min_hz: u16) -> Self {
        Self {
            max_hz,
            vrr: true,
            vrr_min_hz,
        }
    }

    /// Packs the capability into a control value.
    #[must_use]
    pub fn pack(self) -> u32 {
        u32::from(self.max_hz) | (u32::from(self.vrr_min_hz) << 16) | (u32::from(self.vrr) << 24)
    }

    /// Unpacks a control value.
    ///
    /// A value this build cannot make sense of — a refresh rate of zero, or a
    /// variable range whose bottom is above its top — is read as a fixed screen
    /// at the top rate rather than rejected: the worst outcome of a wrong guess
    /// here is one frame rate step, and refusing the message would leave the
    /// host on its default.
    #[must_use]
    pub fn unpack(value: u32) -> Self {
        let max_hz = (value & 0xffff) as u16;
        let vrr_min_hz = ((value >> 16) & 0xff) as u16;
        let vrr = (value >> 24) & 1 == 1 && vrr_min_hz > 0 && vrr_min_hz <= max_hz;
        Self {
            max_hz,
            vrr,
            vrr_min_hz: if vrr { vrr_min_hz } else { 0 },
        }
    }

    /// The JSON object a viewer puts in its own capabilities document.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({
            "maxHz": self.max_hz,
            "vrr": self.vrr,
            "vrrMinHz": self.vrr_min_hz,
        })
    }
}

/// One `SET_DISPLAY` control command (control 29).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetDisplay {
    /// What the screen showing the session can do.
    pub display: DisplayCapability,
}

impl SetDisplay {
    /// The `control` event that carries this command.
    #[must_use]
    pub fn to_control(self) -> ControlEvent {
        ControlEvent {
            command: CONTROL_SET_DISPLAY,
            value: self.display.pack(),
        }
    }

    /// Reads a `SET_DISPLAY` out of a decoded control event.
    ///
    /// Returns `None` for any other command, and for a `SET_DISPLAY` that names
    /// no refresh rate at all: a viewer that does not know its screen sends
    /// nothing rather than a zero.
    #[must_use]
    pub fn from_control(event: &ControlEvent) -> Option<Self> {
        if event.command != CONTROL_SET_DISPLAY {
            return None;
        }
        let display = DisplayCapability::unpack(event.value);
        if display.max_hz == 0 {
            return None;
        }
        Some(Self { display })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_screen_round_trips() {
        let display = DisplayCapability::fixed(60);
        assert_eq!(DisplayCapability::unpack(display.pack()), display);
        assert!(!display.vrr);
    }

    #[test]
    fn a_variable_screen_round_trips() {
        let display = DisplayCapability::variable(240, 48);
        let back = DisplayCapability::unpack(display.pack());
        assert_eq!(back, display);
        assert!(back.vrr);
        assert_eq!(back.vrr_min_hz, 48);
    }

    #[test]
    fn the_packed_value_is_the_documented_layout() {
        // 120 Hz, VRR from 48: 0x78 | 0x30 << 16 | 1 << 24.
        let display = DisplayCapability::variable(120, 48);
        assert_eq!(display.pack(), 0x78 | (0x30 << 16) | (1 << 24));
    }

    #[test]
    fn a_variable_range_above_the_top_is_read_as_fixed() {
        // A viewer that reported 60 Hz with a 120 Hz floor is confused; the
        // host takes the top rate and ignores the range.
        let display = DisplayCapability::unpack(0x3c | (0x78 << 16) | (1 << 24));
        assert_eq!(display.max_hz, 60);
        assert!(!display.vrr);
        assert_eq!(display.vrr_min_hz, 0);
    }

    #[test]
    fn a_zero_refresh_rate_is_not_a_capability() {
        let event = ControlEvent {
            command: CONTROL_SET_DISPLAY,
            value: 0,
        };
        assert!(SetDisplay::from_control(&event).is_none());
    }

    #[test]
    fn another_command_is_not_a_display_capability() {
        let event = ControlEvent {
            command: crate::control::CONTROL_SET_FPS,
            value: 120,
        };
        assert!(SetDisplay::from_control(&event).is_none());
    }

    #[test]
    fn the_packet_is_a_control_frame() {
        let packet = SetDisplay {
            display: DisplayCapability::variable(120, 48),
        }
        .packet();
        assert_eq!(packet[4], PacketType::Control.wire_id());
        let event = ControlEvent::decode(&packet[crate::HEADER_SIZE..]).expect("control");
        assert_eq!(event.command, CONTROL_SET_DISPLAY);
    }

    #[test]
    fn the_json_object_names_the_three_fields() {
        let json = DisplayCapability::variable(120, 48).json();
        assert_eq!(json["maxHz"], 120);
        assert_eq!(json["vrr"], true);
        assert_eq!(json["vrrMinHz"], 48);
    }
}
