//! Mouse, keyboard, gamepad, and ping codecs.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Mouse action byte values.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseAction {
    Move = 0,
    Down = 1,
    Up = 2,
    Scroll = 3,
    /// Pointer-locked path: x/y carry signed deltas.
    Relative = 4,
}

impl MouseAction {
    /// Wire byte for this action.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown actions.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Move),
            1 => Some(Self::Down),
            2 => Some(Self::Up),
            3 => Some(Self::Scroll),
            4 => Some(Self::Relative),
            _ => None,
        }
    }
}

impl TryFrom<u8> for MouseAction {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(ProtocolError::InvalidPayload {
            kind: "mouse action",
        })
    }
}

impl From<MouseAction> for u8 {
    fn from(action: MouseAction) -> Self {
        action.wire_id()
    }
}

/// Decoded `mouse` payload.
///
/// `action` stays a raw byte so an unknown future action is ignored rather than
/// closing the connection, as required by the wire specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub x: u16,
    pub y: u16,
    pub buttons: u8,
    pub action: u8,
    pub scroll_x: i16,
    pub scroll_y: i16,
}

impl MouseEvent {
    /// Parse a mouse payload; longer payloads are accepted and the tail ignored.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 12 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 12 {
            return Err(ProtocolError::PayloadTooShort {
                kind: "mouse",
                needed: 12,
                actual: payload.len(),
            });
        }
        Ok(Self {
            x: read_u16(payload, 0).ok_or_else(|| short("mouse", 12, payload))?,
            y: read_u16(payload, 2).ok_or_else(|| short("mouse", 12, payload))?,
            buttons: payload[4],
            action: payload[5],
            scroll_x: read_i16(payload, 8).ok_or_else(|| short("mouse", 12, payload))?,
            scroll_y: read_i16(payload, 10).ok_or_else(|| short("mouse", 12, payload))?,
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Strict mapping from the action byte.
    ///
    /// # Errors
    ///
    /// `invalid_payload` for an action this crate does not name.
    pub fn mouse_action(self) -> Result<MouseAction, ProtocolError> {
        MouseAction::try_from(self.action)
    }

    /// Encode the 12-byte payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        mouse_payload(
            self.x,
            self.y,
            self.buttons,
            self.action,
            self.scroll_x,
            self.scroll_y,
        )
    }
}

/// Encode a mouse payload.
#[must_use]
pub fn mouse_payload(
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&scroll_x.to_be_bytes());
    payload.extend_from_slice(&scroll_y.to_be_bytes());
    payload
}

/// Encode a complete `mouse` frame.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn mouse_packet(
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
) -> Vec<u8> {
    packet(
        PacketType::Mouse.wire_id(),
        0,
        &mouse_payload(x, y, buttons, action, scroll_x, scroll_y),
    )
}

/// Decoded `key` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEvent {
    pub down: bool,
    pub keysym: u32,
}

impl KeyEvent {
    /// Parse a key payload; longer payloads are accepted and the tail ignored.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 6 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 6 {
            return Err(ProtocolError::PayloadTooShort {
                kind: "key",
                needed: 6,
                actual: payload.len(),
            });
        }
        Ok(Self {
            down: payload[0] != 0,
            keysym: read_u32(payload, 2).ok_or(ProtocolError::PayloadTooShort {
                kind: "key",
                needed: 6,
                actual: payload.len(),
            })?,
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Encode the 6-byte payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        key_payload(self.down, self.keysym)
    }
}

/// Encode a key payload.
#[must_use]
pub fn key_payload(down: bool, keysym: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(u8::from(down));
    payload.push(0);
    payload.extend_from_slice(&keysym.to_be_bytes());
    payload
}

/// Encode a complete `key` frame.
#[must_use]
pub fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    packet(PacketType::Key.wire_id(), 0, &key_payload(down, keysym))
}

/// Decoded `gamepad` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GamepadEvent {
    pub id: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

impl GamepadEvent {
    /// Parse a gamepad payload; longer payloads are accepted and the tail
    /// ignored.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 13 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 13 {
            return Err(ProtocolError::PayloadTooShort {
                kind: "gamepad",
                needed: 13,
                actual: payload.len(),
            });
        }
        Ok(Self {
            id: payload[0],
            buttons: read_u16(payload, 1).ok_or_else(|| short("gamepad", 13, payload))?,
            left_trigger: payload[3],
            right_trigger: payload[4],
            left_stick_x: read_i16(payload, 5).ok_or_else(|| short("gamepad", 13, payload))?,
            left_stick_y: read_i16(payload, 7).ok_or_else(|| short("gamepad", 13, payload))?,
            right_stick_x: read_i16(payload, 9).ok_or_else(|| short("gamepad", 13, payload))?,
            right_stick_y: read_i16(payload, 11).ok_or_else(|| short("gamepad", 13, payload))?,
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Encode the 13-byte payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(13);
        payload.push(self.id);
        payload.extend_from_slice(&self.buttons.to_be_bytes());
        payload.push(self.left_trigger);
        payload.push(self.right_trigger);
        payload.extend_from_slice(&self.left_stick_x.to_be_bytes());
        payload.extend_from_slice(&self.left_stick_y.to_be_bytes());
        payload.extend_from_slice(&self.right_stick_x.to_be_bytes());
        payload.extend_from_slice(&self.right_stick_y.to_be_bytes());
        payload
    }
}

/// Encode a complete `gamepad` frame.
#[must_use]
pub fn gamepad_packet(event: &GamepadEvent) -> Vec<u8> {
    packet(PacketType::Gamepad.wire_id(), 0, &event.encode())
}

/// Encode a complete `ping` frame carrying the client send timestamp.
#[must_use]
pub fn ping_packet(client_send_us: u64) -> Vec<u8> {
    packet(PacketType::Ping.wire_id(), 0, &client_send_us.to_be_bytes())
}

fn short(kind: &'static str, needed: usize, payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind,
        needed,
        actual: payload.len(),
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    let value: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_be_bytes(value))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn read_i16(bytes: &[u8], offset: usize) -> Option<i16> {
    read_u16(bytes, offset).map(|value| i16::from_be_bytes(value.to_be_bytes()))
}

/// Multi-touch contact action.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TouchAction {
    Down = 0,
    Move = 1,
    Up = 2,
    Cancel = 3,
}

impl TouchAction {
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Down),
            1 => Some(Self::Move),
            2 => Some(Self::Up),
            3 => Some(Self::Cancel),
            _ => None,
        }
    }
}

/// Decoded multi-touch contact payload (type 34, Phase 2 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchEvent {
    pub touch_id: u32,
    pub x: u16,
    pub y: u16,
    pub action: u8,
    pub pressure: u16,
    pub major_axis: u16,
    pub minor_axis: u16,
}

impl TouchEvent {
    pub const LEN: usize = 16;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < Self::LEN {
            return Err(ProtocolError::PayloadTooShort {
                kind: "touch",
                needed: Self::LEN,
                actual: payload.len(),
            });
        }
        Ok(Self {
            touch_id: read_u32(payload, 0).ok_or_else(|| short("touch", Self::LEN, payload))?,
            x: read_u16(payload, 4).ok_or_else(|| short("touch", Self::LEN, payload))?,
            y: read_u16(payload, 6).ok_or_else(|| short("touch", Self::LEN, payload))?,
            action: payload[8],
            pressure: read_u16(payload, 10).ok_or_else(|| short("touch", Self::LEN, payload))?,
            major_axis: read_u16(payload, 12).ok_or_else(|| short("touch", Self::LEN, payload))?,
            minor_axis: read_u16(payload, 14).ok_or_else(|| short("touch", Self::LEN, payload))?,
        })
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        touch_payload(
            self.touch_id,
            self.x,
            self.y,
            self.action,
            self.pressure,
            self.major_axis,
            self.minor_axis,
        )
    }

    pub fn touch_action(&self) -> Result<TouchAction, ProtocolError> {
        TouchAction::from_wire(self.action).ok_or(ProtocolError::InvalidPayload {
            kind: "touch action",
        })
    }
}

/// Encodes a multi-touch payload.
#[must_use]
pub fn touch_payload(
    touch_id: u32,
    x: u16,
    y: u16,
    action: u8,
    pressure: u16,
    major_axis: u16,
    minor_axis: u16,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16);
    payload.extend_from_slice(&touch_id.to_be_bytes());
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(action);
    payload.push(0); // reserved
    payload.extend_from_slice(&pressure.to_be_bytes());
    payload.extend_from_slice(&major_axis.to_be_bytes());
    payload.extend_from_slice(&minor_axis.to_be_bytes());
    payload
}

/// Encodes a complete `touch` packet.
#[must_use]
pub fn touch_packet(event: &TouchEvent) -> Vec<u8> {
    packet(PacketType::Touch.wire_id(), 0, &event.encode())
}

/// Pen contact action.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PenAction {
    Down = 0,
    Move = 1,
    Up = 2,
    Hover = 3,
}

impl PenAction {
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Down),
            1 => Some(Self::Move),
            2 => Some(Self::Up),
            3 => Some(Self::Hover),
            _ => None,
        }
    }
}

/// Pen barrel button bit (Phase 2 D5).
pub const PEN_BUTTON_BARREL: u8 = 0x01;
/// Pen eraser button bit (Phase 2 D5).
pub const PEN_BUTTON_ERASER: u8 = 0x02;

/// Decoded pen payload (type 35, Phase 2 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PenEvent {
    pub x: u16,
    pub y: u16,
    pub pressure: u16,
    pub tilt_x: i8,
    pub tilt_y: i8,
    pub buttons: u8,
    pub action: u8,
}

impl PenEvent {
    pub const LEN: usize = 12;

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < Self::LEN {
            return Err(ProtocolError::PayloadTooShort {
                kind: "pen",
                needed: Self::LEN,
                actual: payload.len(),
            });
        }
        Ok(Self {
            x: read_u16(payload, 0).ok_or_else(|| short("pen", Self::LEN, payload))?,
            y: read_u16(payload, 2).ok_or_else(|| short("pen", Self::LEN, payload))?,
            pressure: read_u16(payload, 4).ok_or_else(|| short("pen", Self::LEN, payload))?,
            tilt_x: payload[6].cast_signed(),
            tilt_y: payload[7].cast_signed(),
            buttons: payload[8],
            action: payload[9],
        })
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        pen_payload(
            self.x,
            self.y,
            self.pressure,
            self.tilt_x,
            self.tilt_y,
            self.buttons,
            self.action,
        )
    }

    pub fn pen_action(&self) -> Result<PenAction, ProtocolError> {
        PenAction::from_wire(self.action)
            .ok_or(ProtocolError::InvalidPayload { kind: "pen action" })
    }
}

/// Encodes a pen payload.
#[must_use]
pub fn pen_payload(
    x: u16,
    y: u16,
    pressure: u16,
    tilt_x: i8,
    tilt_y: i8,
    buttons: u8,
    action: u8,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.extend_from_slice(&pressure.to_be_bytes());
    payload.push(tilt_x.cast_unsigned());
    payload.push(tilt_y.cast_unsigned());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes()); // reserved
    payload
}

/// Encodes a complete `pen` packet.
#[must_use]
pub fn pen_packet(event: &PenEvent) -> Vec<u8> {
    packet(PacketType::Pen.wire_id(), 0, &event.encode())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    #[test]
    fn absolute_mouse_matches_the_vector() {
        let payload = crate::vectors::decode_hex("006400c80101000000000000").expect("hex");
        let event = MouseEvent::decode(&payload).expect("mouse");
        assert_eq!(event.x, 100);
        assert_eq!(event.y, 200);
        assert_eq!(event.buttons, 1);
        assert_eq!(event.action, 1);
        assert_eq!(event.scroll_x, 0);
        assert_eq!(event.scroll_y, 0);
        assert_eq!(event.mouse_action(), Ok(MouseAction::Down));
        assert_eq!(event.encode(), payload);
    }

    #[test]
    fn relative_mouse_deltas_are_signed() {
        let payload = [0xff, 0x88, 0xff, 0xf0, 0, 4, 0, 0, 0, 0, 0, 0];
        let event = MouseEvent::decode(&payload).expect("mouse");
        assert_eq!(event.action, 4);
        assert_eq!(event.x.cast_signed(), -120);
        assert_eq!(event.y.cast_signed(), -16);
        assert_eq!(event.mouse_action(), Ok(MouseAction::Relative));
    }

    #[test]
    fn unknown_mouse_actions_are_kept_for_the_host_to_ignore() {
        let event = MouseEvent::decode(&[0, 10, 0, 20, 0, 7, 0, 0, 0, 0, 0, 0]).expect("mouse");
        assert_eq!(event.action, 7);
        assert_eq!(
            event.mouse_action(),
            Err(ProtocolError::InvalidPayload {
                kind: "mouse action"
            })
        );
    }

    #[test]
    fn key_matches_the_vector() {
        let payload = crate::vectors::decode_hex("01000000ffe1").expect("hex");
        let event = KeyEvent::decode(&payload).expect("key");
        assert!(event.down);
        assert_eq!(event.keysym, 0xFFE1);
        assert_eq!(event.encode(), payload);
        assert_eq!(key_packet(true, 0xFFE1)[4], PacketType::Key.wire_id());
    }

    #[test]
    fn gamepad_roundtrips_the_vector() {
        let event = GamepadEvent {
            id: 1,
            buttons: 0x8001,
            left_trigger: 128,
            right_trigger: 255,
            left_stick_x: -12345,
            left_stick_y: 23456,
            right_stick_x: 32000,
            right_stick_y: -32000,
        };
        let frame = gamepad_packet(&event);
        assert_eq!(frame[4], PacketType::Gamepad.wire_id());
        let parsed = GamepadEvent::decode(&frame[HEADER_SIZE..]).expect("gamepad");
        assert_eq!(parsed, event);
        assert_eq!(parsed.encode(), frame[HEADER_SIZE..].to_vec());
    }

    #[test]
    fn ping_matches_the_vector() {
        let frame = ping_packet(0x0123_4567_89ab_cdef);
        assert_eq!(
            frame,
            crate::vectors::decode_hex("4f594e310700000000000000000000080123456789abcdef")
                .expect("hex")
        );
    }

    #[test]
    fn short_input_payloads_are_rejected() {
        assert!(MouseEvent::decode(&[0; 11]).is_err());
        assert!(KeyEvent::decode(&[0; 5]).is_err());
        assert!(GamepadEvent::decode(&[0; 12]).is_err());
        assert!(MouseEvent::parse(&[0; 11]).is_none());
        assert!(TouchEvent::decode(&[0; 15]).is_err());
        assert!(PenEvent::decode(&[0; 11]).is_err());
    }

    #[test]
    fn touch_and_pen_events_round_trip() {
        let touch = TouchEvent {
            touch_id: 101,
            x: 640,
            y: 480,
            action: TouchAction::Down.wire_id(),
            pressure: 32768,
            major_axis: 20,
            minor_axis: 15,
        };
        let packet = touch_packet(&touch);
        assert_eq!(packet[4], PacketType::Touch.wire_id());
        let decoded_touch = TouchEvent::decode(&packet[HEADER_SIZE..]).expect("decode touch");
        assert_eq!(decoded_touch, touch);
        assert_eq!(decoded_touch.touch_action(), Ok(TouchAction::Down));

        let pen = PenEvent {
            x: 1024,
            y: 768,
            pressure: 50000,
            tilt_x: -30,
            tilt_y: 45,
            buttons: 0x03, // tip + barrel
            action: PenAction::Move.wire_id(),
        };
        let packet_pen = pen_packet(&pen);
        assert_eq!(packet_pen[4], PacketType::Pen.wire_id());
        let decoded_pen = PenEvent::decode(&packet_pen[HEADER_SIZE..]).expect("decode pen");
        assert_eq!(decoded_pen, pen);
        assert_eq!(decoded_pen.pen_action(), Ok(PenAction::Move));
    }
}
