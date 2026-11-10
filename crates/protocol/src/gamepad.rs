//! Gamepad wire codecs: pad lifecycle, rumble, and the shared button layout.
//!
//! Phase 3 plan 03. Three things live here so the host, the viewers and the
//! FFI layers cannot disagree about them:
//!
//! - [`GamepadState`], the full pad snapshot. It is the body of the UDP
//!   `gamepad` input kind (5) and the shape a [`crate::GamepadSink`] takes, so
//!   one struct describes both the wire and the injection call.
//! - The pad lifecycle messages on the reliable OYN1 path: [`PadAttach`] (38),
//!   [`PadDetach`] (39), [`PadAssign`] (40) and [`Rumble`] (41).
//! - The button bit layout, which is XInput's `wButtons` in the low 16 bits
//!   plus the bits XInput has no room for.
//!
//! Rumble also travels as OYN2 type 16 with the same 7-byte body; the TCP copy
//! (type 41) is the fallback for a viewer whose UDP path is blocked.
//!
//! Payload layouts (big-endian):
//!
//! | message | body |
//! |---|---|
//! | [`GamepadState`] | `pad u8, buttons u32, lt u16, rt u16, lx i16, ly i16, rx i16, ry i16` |
//! | [`PadAttach`] | `pad u8, kind u8, name_len u8, name[name_len]` |
//! | [`PadDetach`] | `pad u8` |
//! | [`PadAssign`] | `pad u8, slot u8, reason u8` |
//! | [`Rumble`] | `pad u8, low u16, high u16, ttl_ms u16` |

use alloc::string::String;
use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Most pads one host accepts across all its viewers.
pub const MAX_PADS: u8 = 4;
/// Longest pad name on the wire, in UTF-8 bytes.
pub const MAX_PAD_NAME: usize = 64;
/// [`PadAssign::slot`] value meaning the host refused the pad.
pub const PAD_SLOT_REFUSED: u8 = 255;
/// The `ttl_ms` the host stamps on every rumble datagram.
pub const RUMBLE_TTL_MS: u16 = 250;

// XInput `wButtons`, bits 0-15. The values are XInput's own so a host can pass
// the mask straight to a virtual Xbox 360 pad.
/// D-pad up.
pub const PAD_DPAD_UP: u32 = 0x0001;
/// D-pad down.
pub const PAD_DPAD_DOWN: u32 = 0x0002;
/// D-pad left.
pub const PAD_DPAD_LEFT: u32 = 0x0004;
/// D-pad right.
pub const PAD_DPAD_RIGHT: u32 = 0x0008;
/// Menu / start.
pub const PAD_START: u32 = 0x0010;
/// View / back.
pub const PAD_BACK: u32 = 0x0020;
/// Left stick click.
pub const PAD_LEFT_THUMB: u32 = 0x0040;
/// Right stick click.
pub const PAD_RIGHT_THUMB: u32 = 0x0080;
/// Left bumper.
pub const PAD_LEFT_SHOULDER: u32 = 0x0100;
/// Right bumper.
pub const PAD_RIGHT_SHOULDER: u32 = 0x0200;
/// Bottom face button.
pub const PAD_A: u32 = 0x1000;
/// Right face button.
pub const PAD_B: u32 = 0x2000;
/// Left face button.
pub const PAD_X: u32 = 0x4000;
/// Top face button.
pub const PAD_Y: u32 = 0x8000;

// Bits XInput has no room for. A virtual Xbox 360 pad cannot express them, so
// the host drops them when it injects; they exist so a viewer can report the
// whole physical pad and a future sink can use them.
/// Guide / home button.
pub const PAD_GUIDE: u32 = 1 << 16;
/// Share / capture button.
pub const PAD_SHARE: u32 = 1 << 17;
/// First back paddle.
pub const PAD_PADDLE_1: u32 = 1 << 18;
/// Second back paddle.
pub const PAD_PADDLE_2: u32 = 1 << 19;
/// Third back paddle.
pub const PAD_PADDLE_3: u32 = 1 << 20;
/// Fourth back paddle.
pub const PAD_PADDLE_4: u32 = 1 << 21;

/// Every bit this protocol assigns; anything else is a malformed snapshot.
pub const PAD_BUTTONS_KNOWN: u32 = PAD_DPAD_UP
    | PAD_DPAD_DOWN
    | PAD_DPAD_LEFT
    | PAD_DPAD_RIGHT
    | PAD_START
    | PAD_BACK
    | PAD_LEFT_THUMB
    | PAD_RIGHT_THUMB
    | PAD_LEFT_SHOULDER
    | PAD_RIGHT_SHOULDER
    | PAD_A
    | PAD_B
    | PAD_X
    | PAD_Y
    | PAD_GUIDE
    | PAD_SHARE
    | PAD_PADDLE_1
    | PAD_PADDLE_2
    | PAD_PADDLE_3
    | PAD_PADDLE_4;

/// What kind of physical pad a viewer attached.
///
/// The host maps every kind to the same virtual Xbox 360 pad; the kind is for
/// the viewer's own UI and for the host's logs.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadKind {
    /// Xbox layout.
    Xbox = 0,
    /// PlayStation layout.
    PlayStation = 1,
    /// Switch layout.
    Switch = 2,
    /// Anything else.
    Generic = 3,
    /// The on-screen gamepad (plan 06).
    Touch = 4,
}

impl PadKind {
    /// Wire byte for this kind.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown kinds.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Xbox),
            1 => Some(Self::PlayStation),
            2 => Some(Self::Switch),
            3 => Some(Self::Generic),
            4 => Some(Self::Touch),
            _ => None,
        }
    }
}

/// Why the host answered a [`PadAttach`] with a [`PadAssign`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PadAssignReason {
    /// The pad owns `slot`.
    Assigned = 0,
    /// All [`MAX_PADS`] slots are taken.
    NoFreeSlot = 1,
    /// The host does not emulate this kind.
    UnsupportedKind = 2,
    /// The viewer may not send gamepad input.
    NotPermitted = 3,
}

impl PadAssignReason {
    /// Wire byte for this reason.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown reasons.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Assigned),
            1 => Some(Self::NoFreeSlot),
            2 => Some(Self::UnsupportedKind),
            3 => Some(Self::NotPermitted),
            _ => None,
        }
    }
}

/// One complete pad snapshot.
///
/// Triggers are 16-bit on the wire and scaled to 8-bit for an Xbox 360 pad.
/// Sticks use XInput's signed range with Y up. A snapshot is idempotent: the
/// host applies the newest one and a lost datagram is repaired by the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GamepadState {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// [`PAD_A`] and friends.
    pub buttons: u32,
    /// Left trigger, `0..=65535`.
    pub left_trigger: u16,
    /// Right trigger, `0..=65535`.
    pub right_trigger: u16,
    /// Left stick X, `-32768..=32767`.
    pub left_stick_x: i16,
    /// Left stick Y, `-32768..=32767`, up positive.
    pub left_stick_y: i16,
    /// Right stick X.
    pub right_stick_x: i16,
    /// Right stick Y, up positive.
    pub right_stick_y: i16,
}

impl GamepadState {
    /// Payload length in bytes.
    pub const LEN: usize = 1 + 4 + 2 + 2 + 2 + 2 + 2 + 2;

    /// A pad with nothing pressed and both sticks centred.
    #[must_use]
    pub const fn neutral(pad: u8) -> Self {
        Self {
            pad,
            buttons: 0,
            left_trigger: 0,
            right_trigger: 0,
            left_stick_x: 0,
            left_stick_y: 0,
            right_stick_x: 0,
            right_stick_y: 0,
        }
    }

    /// Whether nothing is pressed and both sticks are centred.
    #[must_use]
    pub const fn is_neutral(&self) -> bool {
        self.buttons == 0
            && self.left_trigger == 0
            && self.right_trigger == 0
            && self.left_stick_x == 0
            && self.left_stick_y == 0
            && self.right_stick_x == 0
            && self.right_stick_y == 0
    }

    /// Encodes the payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(self.pad);
        out.extend_from_slice(&self.buttons.to_be_bytes());
        out.extend_from_slice(&self.left_trigger.to_be_bytes());
        out.extend_from_slice(&self.right_trigger.to_be_bytes());
        out.extend_from_slice(&self.left_stick_x.to_be_bytes());
        out.extend_from_slice(&self.left_stick_y.to_be_bytes());
        out.extend_from_slice(&self.right_stick_x.to_be_bytes());
        out.extend_from_slice(&self.right_stick_y.to_be_bytes());
        out
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::PayloadLengthMismatch`] for a wrong length, and
    /// [`ProtocolError::InvalidPayload`] for a button bit this protocol does
    /// not assign.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        let state = Self {
            pad: payload[0],
            buttons: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
            left_trigger: u16::from_be_bytes([payload[5], payload[6]]),
            right_trigger: u16::from_be_bytes([payload[7], payload[8]]),
            left_stick_x: i16::from_be_bytes([payload[9], payload[10]]),
            left_stick_y: i16::from_be_bytes([payload[11], payload[12]]),
            right_stick_x: i16::from_be_bytes([payload[13], payload[14]]),
            right_stick_y: i16::from_be_bytes([payload[15], payload[16]]),
        };
        if state.buttons & !PAD_BUTTONS_KNOWN != 0 {
            return Err(ProtocolError::InvalidPayload {
                kind: "gamepad buttons",
            });
        }
        Ok(state)
    }
}

/// Viewer to host: a pad appeared (OYN1 type 38).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PadAttach {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// What the person is holding.
    pub kind: PadKind,
    /// Human-readable name for the host's device list; may be empty.
    pub name: String,
}

impl PadAttach {
    /// Encodes the payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::InvalidPayload`] when the name is longer than
    /// [`MAX_PAD_NAME`] bytes.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let name = self.name.as_bytes();
        if name.len() > MAX_PAD_NAME {
            return Err(ProtocolError::InvalidPayload {
                kind: "padAttach name",
            });
        }
        let mut out = Vec::with_capacity(3 + name.len());
        out.push(self.pad);
        out.push(self.kind.wire_id());
        out.push(name.len() as u8);
        out.extend_from_slice(name);
        Ok(out)
    }

    /// The complete OYN1 packet.
    ///
    /// # Errors
    ///
    /// Propagates [`Self::encode`]'s validation.
    pub fn packet(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(packet(PacketType::PadAttach.wire_id(), 0, &self.encode()?))
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError`] for a short header, a name length that disagrees with
    /// the payload, an unknown kind, or a name that is not UTF-8.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let header = payload.get(..3).ok_or(ProtocolError::PayloadTooShort {
            kind: "padAttach",
            needed: 3,
            actual: payload.len(),
        })?;
        let name_len = usize::from(header[2]);
        if name_len > MAX_PAD_NAME {
            return Err(ProtocolError::InvalidPayload {
                kind: "padAttach name",
            });
        }
        let name = payload
            .get(3..3 + name_len)
            .ok_or(ProtocolError::PayloadTooShort {
                kind: "padAttach",
                needed: 3 + name_len,
                actual: payload.len(),
            })?;
        if payload.len() != 3 + name_len {
            return Err(ProtocolError::InvalidPayload {
                kind: "padAttach trailing bytes",
            });
        }
        let kind = PadKind::from_wire(header[1]).ok_or(ProtocolError::InvalidPayload {
            kind: "padAttach kind",
        })?;
        let name = core::str::from_utf8(name).map_err(|_| ProtocolError::InvalidPayload {
            kind: "padAttach name",
        })?;
        Ok(Self {
            pad: header[0],
            kind,
            name: String::from(name),
        })
    }
}

/// Viewer to host: a pad went away (OYN1 type 39).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadDetach {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
}

impl PadDetach {
    /// Payload length in bytes.
    pub const LEN: usize = 1;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        alloc::vec![self.pad]
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(self) -> Vec<u8> {
        packet(PacketType::PadDetach.wire_id(), 0, &self.encode())
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::PayloadLengthMismatch`] for a wrong length.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        Ok(Self { pad: payload[0] })
    }
}

/// Host to viewer: which player number a pad got (OYN1 type 40).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PadAssign {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// Player slot 0-3, or [`PAD_SLOT_REFUSED`].
    pub slot: u8,
    /// Why the host answered this way.
    pub reason: PadAssignReason,
}

impl PadAssign {
    /// Payload length in bytes.
    pub const LEN: usize = 3;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        alloc::vec![self.pad, self.slot, self.reason.wire_id()]
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(self) -> Vec<u8> {
        packet(PacketType::PadAssign.wire_id(), 0, &self.encode())
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError`] for a wrong length, a slot above [`MAX_PADS`] that is
    /// not [`PAD_SLOT_REFUSED`], or an unknown reason.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        if payload[1] != PAD_SLOT_REFUSED && payload[1] >= MAX_PADS {
            return Err(ProtocolError::InvalidPayload {
                kind: "padAssign slot",
            });
        }
        let reason =
            PadAssignReason::from_wire(payload[2]).ok_or(ProtocolError::InvalidPayload {
                kind: "padAssign reason",
            })?;
        Ok(Self {
            pad: payload[0],
            slot: payload[1],
            reason,
        })
    }
}

/// Host to viewer: spin the motors (OYN2 type 16, or OYN1 type 41 as fallback).
///
/// The host repeats a non-zero rumble every 100 ms with a fresh
/// [`RUMBLE_TTL_MS`]; the viewer stops the motors when the ttl passes without a
/// refresh, so a lost "stop" ends within 250 ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rumble {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// Low-frequency (large) motor, `0..=65535`.
    pub low: u16,
    /// High-frequency (small) motor, `0..=65535`.
    pub high: u16,
    /// How long this command stays valid, in milliseconds.
    pub ttl_ms: u16,
}

impl Rumble {
    /// Payload length in bytes.
    pub const LEN: usize = 1 + 2 + 2 + 2;

    /// Whether both motors are off.
    #[must_use]
    pub const fn is_stop(&self) -> bool {
        self.low == 0 && self.high == 0
    }

    /// Encodes the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(self.pad);
        out.extend_from_slice(&self.low.to_be_bytes());
        out.extend_from_slice(&self.high.to_be_bytes());
        out.extend_from_slice(&self.ttl_ms.to_be_bytes());
        out
    }

    /// The complete OYN1 packet (type 41), for a viewer whose UDP path is
    /// blocked.
    #[must_use]
    pub fn packet(self) -> Vec<u8> {
        packet(PacketType::Rumble.wire_id(), 0, &self.encode())
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::PayloadLengthMismatch`] for a wrong length.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        Ok(Self {
            pad: payload[0],
            low: u16::from_be_bytes([payload[1], payload[2]]),
            high: u16::from_be_bytes([payload[3], payload[4]]),
            ttl_ms: u16::from_be_bytes([payload[5], payload[6]]),
        })
    }
}

/// The host's `gamepad` capabilities object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GamepadCapability {
    /// Protocol version.
    pub version: u8,
    /// Pads this host accepts across all viewers.
    pub max_pads: u8,
}

impl GamepadCapability {
    /// The object a Windows host with a working sink sends.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            version: 1,
            max_pads: MAX_PADS,
        }
    }

    /// The JSON object.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({
            "version": self.version,
            "maxPads": self.max_pads,
            "kinds": ["xbox360"],
        })
    }
}

/// The viewer's `gamepad` capabilities object.
///
/// A viewer sends this in its own capabilities so the host knows whether to
/// bother sending rumble back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerGamepadCapability {
    /// Protocol version.
    pub version: u8,
    /// The viewer can drive a rumble motor.
    pub rumble: bool,
}

impl ViewerGamepadCapability {
    /// The object a viewer with a rumble-capable pad sends.
    #[must_use]
    pub const fn current(rumble: bool) -> Self {
        Self { version: 1, rumble }
    }

    /// The JSON object.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({ "version": self.version, "rumble": self.rumble })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sample_state() -> GamepadState {
        GamepadState {
            pad: 2,
            buttons: PAD_A | PAD_DPAD_UP | PAD_GUIDE,
            left_trigger: 0x1234,
            right_trigger: 0xffff,
            left_stick_x: -1,
            left_stick_y: 32767,
            right_stick_x: -32768,
            right_stick_y: 0,
        }
    }

    #[test]
    fn gamepad_state_round_trips_and_pins_its_bytes() {
        let state = sample_state();
        let payload = state.encode();
        assert_eq!(
            payload,
            alloc::vec![
                0x02, // pad
                0x00, 0x01, 0x10, 0x01, // buttons: A | DPAD_UP | GUIDE
                0x12, 0x34, // left trigger
                0xff, 0xff, // right trigger
                0xff, 0xff, // left stick x = -1
                0x7f, 0xff, // left stick y = 32767
                0x80, 0x00, // right stick x = -32768
                0x00, 0x00, // right stick y
            ]
        );
        assert_eq!(payload.len(), GamepadState::LEN);
        assert_eq!(GamepadState::decode(&payload).unwrap(), state);
    }

    #[test]
    fn gamepad_state_rejects_a_wrong_length_and_unassigned_bits() {
        assert!(GamepadState::decode(&[0; 16]).is_err());
        assert!(GamepadState::decode(&[0; 18]).is_err());
        let mut payload = GamepadState::neutral(0).encode();
        // Bit 22 is not assigned by this protocol.
        payload[1] = 0x00;
        payload[2] = 0x40;
        assert!(GamepadState::decode(&payload).is_err());
    }

    #[test]
    fn a_neutral_pad_is_recognised() {
        assert!(GamepadState::neutral(3).is_neutral());
        assert!(!sample_state().is_neutral());
        assert!(
            !GamepadState {
                left_stick_x: 1,
                ..GamepadState::neutral(0)
            }
            .is_neutral()
        );
    }

    #[test]
    fn pad_attach_round_trips_and_pins_its_bytes() {
        let attach = PadAttach {
            pad: 1,
            kind: PadKind::PlayStation,
            name: String::from("DualSense"),
        };
        let payload = attach.encode().unwrap();
        assert_eq!(
            payload,
            alloc::vec![
                0x01, 0x01, 0x09, b'D', b'u', b'a', b'l', b'S', b'e', b'n', b's', b'e'
            ]
        );
        assert_eq!(PadAttach::decode(&payload).unwrap(), attach);
        assert_eq!(attach.packet().unwrap()[4], 38);
    }

    #[test]
    fn pad_attach_rejects_bad_names_and_kinds() {
        // Name longer than the cap.
        assert!(
            PadAttach {
                pad: 0,
                kind: PadKind::Xbox,
                name: "x".repeat(MAX_PAD_NAME + 1),
            }
            .encode()
            .is_err()
        );
        // A name length that runs past the payload.
        assert!(PadAttach::decode(&[0, 0, 9, b'a']).is_err());
        // Trailing bytes after the name.
        assert!(PadAttach::decode(&[0, 0, 1, b'a', b'b']).is_err());
        // Unknown kind.
        assert!(PadAttach::decode(&[0, 9, 0]).is_err());
        // Not UTF-8.
        assert!(PadAttach::decode(&[0, 0, 1, 0xff]).is_err());
        // Empty name is allowed.
        assert_eq!(
            PadAttach::decode(&[0, 0, 0]).unwrap(),
            PadAttach {
                pad: 0,
                kind: PadKind::Xbox,
                name: String::new(),
            }
        );
    }

    #[test]
    fn pad_detach_is_one_byte() {
        let detach = PadDetach { pad: 3 };
        assert_eq!(detach.encode(), alloc::vec![3]);
        assert_eq!(PadDetach::decode(&[3]).unwrap(), detach);
        assert!(PadDetach::decode(&[]).is_err());
        assert!(PadDetach::decode(&[3, 0]).is_err());
        assert_eq!(detach.packet()[4], 39);
    }

    #[test]
    fn pad_assign_round_trips_and_rejects_a_bad_slot() {
        let assign = PadAssign {
            pad: 1,
            slot: 2,
            reason: PadAssignReason::Assigned,
        };
        assert_eq!(assign.encode(), alloc::vec![1, 2, 0]);
        assert_eq!(PadAssign::decode(&assign.encode()).unwrap(), assign);
        assert_eq!(assign.packet()[4], 40);

        let refused = PadAssign {
            pad: 1,
            slot: PAD_SLOT_REFUSED,
            reason: PadAssignReason::NoFreeSlot,
        };
        assert_eq!(PadAssign::decode(&refused.encode()).unwrap(), refused);

        // A slot at or above the pad cap is malformed unless it is the refusal.
        assert!(PadAssign::decode(&[0, MAX_PADS, 0]).is_err());
        // Unknown reason.
        assert!(PadAssign::decode(&[0, 0, 9]).is_err());
        assert!(PadAssign::decode(&[0, 0]).is_err());
    }

    #[test]
    fn rumble_round_trips_and_pins_its_bytes() {
        let rumble = Rumble {
            pad: 1,
            low: 0x8000,
            high: 0x0001,
            ttl_ms: RUMBLE_TTL_MS,
        };
        let payload = rumble.encode();
        assert_eq!(
            payload,
            alloc::vec![0x01, 0x80, 0x00, 0x00, 0x01, 0x00, 0xfa]
        );
        assert_eq!(payload.len(), Rumble::LEN);
        assert_eq!(Rumble::decode(&payload).unwrap(), rumble);
        assert_eq!(rumble.packet()[4], 41);
        assert!(!rumble.is_stop());
        assert!(
            Rumble {
                low: 0,
                high: 0,
                ..rumble
            }
            .is_stop()
        );
        assert!(Rumble::decode(&[0; 6]).is_err());
    }

    #[test]
    fn capability_objects_have_the_documented_shape() {
        assert_eq!(
            GamepadCapability::current().json().to_string(),
            r#"{"kinds":["xbox360"],"maxPads":4,"version":1}"#
        );
        assert_eq!(
            ViewerGamepadCapability::current(true).json().to_string(),
            r#"{"rumble":true,"version":1}"#
        );
        assert_eq!(
            ViewerGamepadCapability::current(false).json().to_string(),
            r#"{"rumble":false,"version":1}"#
        );
    }

    #[test]
    fn every_button_bit_is_distinct_and_inside_the_known_mask() {
        let bits = [
            PAD_DPAD_UP,
            PAD_DPAD_DOWN,
            PAD_DPAD_LEFT,
            PAD_DPAD_RIGHT,
            PAD_START,
            PAD_BACK,
            PAD_LEFT_THUMB,
            PAD_RIGHT_THUMB,
            PAD_LEFT_SHOULDER,
            PAD_RIGHT_SHOULDER,
            PAD_A,
            PAD_B,
            PAD_X,
            PAD_Y,
            PAD_GUIDE,
            PAD_SHARE,
            PAD_PADDLE_1,
            PAD_PADDLE_2,
            PAD_PADDLE_3,
            PAD_PADDLE_4,
        ];
        let mut seen = 0u32;
        for bit in bits {
            assert_eq!(bit.count_ones(), 1, "{bit:#x} is one bit");
            assert_eq!(seen & bit, 0, "{bit:#x} is not repeated");
            assert_eq!(PAD_BUTTONS_KNOWN & bit, bit, "{bit:#x} is known");
            seen |= bit;
        }
        assert_eq!(seen, PAD_BUTTONS_KNOWN);
        // The low 16 bits are XInput's own values.
        assert_eq!(PAD_A, 0x1000);
        assert_eq!(PAD_Y, 0x8000);
    }
}
