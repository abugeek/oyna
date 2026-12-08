//! Input over UDP with redundancy, and the local-cursor messages (plan 10).
//!
//! Input used to travel only on the TLS/TCP control connection, so one lost
//! segment delayed every later click by a retransmission timeout. These codecs
//! are the unreliable, redundant path: an [`InputBatch`] carries all
//! unacknowledged button/key/scroll events plus the newest pointer position,
//! and the host answers with an [`InputAck`]. A viewer that cannot use UDP
//! mirrors the same sequence numbers on OYN1 type 28 so nothing is lost.
//!
//! Payload layouts (big-endian; `seq u32, kind u8, body` per event):
//!
//! | kind | name | body |
//! |---|---|---|
//! | 0 | pointer | `stream_id u8, x u16, y u16, buttons u8` |
//! | 1 | button | `stream_id u8, button u8, down u8` |
//! | 2 | scroll | `stream_id u8, dx i16, dy i16, precise u8` |
//! | 3 | key | `keysym u32, hid_usage u16, down u8` |
//! | 4 | relative | `stream_id u8, total_dx i32, total_dy i32, buttons u8` |
//! | 5 | gamepad | [`GamepadState`] |
//!
//! Kinds 4 and 5 are `udpInput` version 2 (Phase 3 plan 03). Both are
//! idempotent snapshots rather than deltas, so a lost datagram costs nothing
//! and a duplicate or a reorder injects nothing: the host keeps the newest
//! total per stream and the newest snapshot per pad. A peer that never
//! advertised version 2 is never sent either kind.
//!
//! [`InputBatch`]: `count u8`, then `count` events.
//! [`InputAck`]: `highest_contiguous_seq u32`.
//! [`CursorUpdate`]: `stream_id u8, shape_id u32, x u16, y u16, visible u8`.
//! [`CursorShape`] (OYN1 type 27): `shape_id u32, hotspot_x u16, hotspot_y u16,
//! width u16, height u16, scale_percent u16, flags u8, x u16, y u16`, then
//! `width * height * 4` bytes of premultiplied BGRA.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::gamepad::GamepadState;
use crate::header::PacketType;
use crate::{MAX_OYN1_PAYLOAD, packet};

/// Largest cursor the host may send, in pixels per side.
pub const MAX_CURSOR_SIDE: u16 = 256;
/// Most events one [`InputBatch`] may carry.
pub const MAX_INPUT_BATCH: usize = 64;
/// Flag bit 0 on a [`CursorShape`]: position-only update (no pixels).
pub const CURSOR_FLAG_POSITION_ONLY: u8 = 0x01;
/// Flag bit 1: the cursor is visible.
pub const CURSOR_FLAG_VISIBLE: u8 = 0x02;

/// One input event, as the viewer sends it and the host applies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// Absolute pointer position on one display stream.
    Pointer {
        /// Display stream (0 = the session's hello stream).
        stream_id: u8,
        /// X in the negotiated frame size.
        x: u16,
        /// Y in the negotiated frame size.
        y: u16,
        /// Mouse button bit mask.
        buttons: u8,
    },
    /// A button press or release.
    Button {
        /// Display stream.
        stream_id: u8,
        /// Button index (0 left, 1 right, 2 middle).
        button: u8,
        /// True for press.
        down: bool,
    },
    /// A scroll step. `precise` means pixels rather than wheel notches.
    Scroll {
        /// Display stream.
        stream_id: u8,
        /// Horizontal delta.
        dx: i16,
        /// Vertical delta.
        dy: i16,
        /// Physical (trackpad) scrolling.
        precise: bool,
    },
    /// A key, by X11 keysym and by physical position.
    Key {
        /// X11 keysym.
        keysym: u32,
        /// USB HID usage page 7, or 0 when unknown.
        hid_usage: u16,
        /// True for press.
        down: bool,
    },
    /// Pointer-locked motion as a running total (Phase 3 plan 03).
    ///
    /// The viewer counts every pixel it has ever sent on this stream; the host
    /// injects `total − last_applied`. A lost datagram therefore loses nothing,
    /// and a duplicate or a reorder injects nothing.
    Relative {
        /// Display stream (0 = the session's hello stream).
        stream_id: u8,
        /// Wrapping total of horizontal motion since the session started.
        total_dx: i32,
        /// Wrapping total of vertical motion since the session started.
        total_dy: i32,
        /// Mouse button bit mask at the time of the move.
        buttons: u8,
    },
    /// One complete pad snapshot (Phase 3 plan 03).
    ///
    /// The body is [`GamepadState`]'s encoding. A snapshot is idempotent, so
    /// the host applies the newest one per pad and a lost datagram is repaired
    /// by the next keep-alive.
    Gamepad {
        /// The pad and everything it is doing.
        state: GamepadState,
    },
}

impl InputEvent {
    const KIND_POINTER: u8 = 0;
    const KIND_BUTTON: u8 = 1;
    const KIND_SCROLL: u8 = 2;
    const KIND_KEY: u8 = 3;
    const KIND_RELATIVE: u8 = 4;
    const KIND_GAMEPAD: u8 = 5;

    /// Encoded length including the kind byte, excluding `seq`.
    #[must_use]
    pub const fn body_len(self) -> usize {
        match self {
            // Pointer and scroll share a layout width; keep them separate for
            // readability but let clippy see one arm.
            Self::Pointer { .. } | Self::Scroll { .. } => 1 + 1 + 2 + 2 + 1,
            Self::Button { .. } => 1 + 1 + 1 + 1,
            Self::Key { .. } => 1 + 4 + 2 + 1,
            Self::Relative { .. } => 1 + 1 + 4 + 4 + 1,
            Self::Gamepad { .. } => 1 + GamepadState::LEN,
        }
    }

    fn encode_into(self, out: &mut Vec<u8>) {
        match self {
            Self::Pointer {
                stream_id,
                x,
                y,
                buttons,
            } => {
                out.push(Self::KIND_POINTER);
                out.push(stream_id);
                out.extend_from_slice(&x.to_be_bytes());
                out.extend_from_slice(&y.to_be_bytes());
                out.push(buttons);
            }
            Self::Button {
                stream_id,
                button,
                down,
            } => {
                out.push(Self::KIND_BUTTON);
                out.push(stream_id);
                out.push(button);
                out.push(u8::from(down));
            }
            Self::Scroll {
                stream_id,
                dx,
                dy,
                precise,
            } => {
                out.push(Self::KIND_SCROLL);
                out.push(stream_id);
                out.extend_from_slice(&dx.to_be_bytes());
                out.extend_from_slice(&dy.to_be_bytes());
                out.push(u8::from(precise));
            }
            Self::Key {
                keysym,
                hid_usage,
                down,
            } => {
                out.push(Self::KIND_KEY);
                out.extend_from_slice(&keysym.to_be_bytes());
                out.extend_from_slice(&hid_usage.to_be_bytes());
                out.push(u8::from(down));
            }
            Self::Relative {
                stream_id,
                total_dx,
                total_dy,
                buttons,
            } => {
                out.push(Self::KIND_RELATIVE);
                out.push(stream_id);
                out.extend_from_slice(&total_dx.to_be_bytes());
                out.extend_from_slice(&total_dy.to_be_bytes());
                out.push(buttons);
            }
            Self::Gamepad { state } => {
                out.push(Self::KIND_GAMEPAD);
                out.extend_from_slice(&state.encode());
            }
        }
    }

    /// Decodes one event: the kind byte followed by its body.
    fn decode(kind_and_body: &[u8]) -> Result<Self, ProtocolError> {
        let (&kind, payload) =
            kind_and_body
                .split_first()
                .ok_or(ProtocolError::InvalidPayload {
                    kind: "input event",
                })?;
        match kind {
            Self::KIND_POINTER if payload.len() == 6 => Ok(Self::Pointer {
                stream_id: payload[0],
                x: u16::from_be_bytes([payload[1], payload[2]]),
                y: u16::from_be_bytes([payload[3], payload[4]]),
                buttons: payload[5],
            }),
            Self::KIND_BUTTON if payload.len() == 3 => Ok(Self::Button {
                stream_id: payload[0],
                button: payload[1],
                down: payload[2] != 0,
            }),
            Self::KIND_SCROLL if payload.len() == 6 => Ok(Self::Scroll {
                stream_id: payload[0],
                dx: i16::from_be_bytes([payload[1], payload[2]]),
                dy: i16::from_be_bytes([payload[3], payload[4]]),
                precise: payload[5] != 0,
            }),
            Self::KIND_KEY if payload.len() == 7 => Ok(Self::Key {
                keysym: u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]),
                hid_usage: u16::from_be_bytes([payload[4], payload[5]]),
                down: payload[6] != 0,
            }),
            Self::KIND_RELATIVE if payload.len() == 10 => Ok(Self::Relative {
                stream_id: payload[0],
                total_dx: i32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
                total_dy: i32::from_be_bytes([payload[5], payload[6], payload[7], payload[8]]),
                buttons: payload[9],
            }),
            Self::KIND_GAMEPAD => Ok(Self::Gamepad {
                state: GamepadState::decode(payload)?,
            }),
            _ => Err(ProtocolError::InvalidPayload {
                kind: "input event",
            }),
        }
    }
}

/// One redundant input datagram.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InputBatch {
    /// Events in sequence order, each with the shared per-session sequence.
    pub events: Vec<(u32, InputEvent)>,
}

impl InputBatch {
    /// Encodes the payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::InvalidPayload`] for more than [`MAX_INPUT_BATCH`]
    /// events; a caller that coalesces per the plan never exceeds it.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if self.events.len() > MAX_INPUT_BATCH {
            return Err(ProtocolError::InvalidPayload {
                kind: "input batch too large",
            });
        }
        let capacity = 1 + self
            .events
            .iter()
            .map(|(_, event)| 4 + event.body_len())
            .sum::<usize>();
        let mut out = Vec::with_capacity(capacity);
        out.push(self.events.len() as u8);
        for (seq, event) in &self.events {
            out.extend_from_slice(&seq.to_be_bytes());
            event.encode_into(&mut out);
        }
        Ok(out)
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError`] when the count, a length or a kind is invalid. Never
    /// panics on untrusted bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let count = usize::from(*payload.first().ok_or(ProtocolError::InvalidPayload {
            kind: "input batch",
        })?);
        if count > MAX_INPUT_BATCH {
            return Err(ProtocolError::InvalidPayload {
                kind: "input batch count",
            });
        }
        let mut events = Vec::with_capacity(count);
        let mut offset = 1;
        for _ in 0..count {
            let header = payload
                .get(offset..offset + 5)
                .ok_or(ProtocolError::InvalidPayload {
                    kind: "input event header",
                })?;
            let seq = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
            let kind = header[4];
            let body_len = match kind {
                InputEvent::KIND_POINTER | InputEvent::KIND_SCROLL => 6,
                InputEvent::KIND_BUTTON => 3,
                InputEvent::KIND_KEY => 7,
                InputEvent::KIND_RELATIVE => 10,
                InputEvent::KIND_GAMEPAD => GamepadState::LEN,
                _ => {
                    return Err(ProtocolError::InvalidPayload {
                        kind: "input event kind",
                    });
                }
            };
            let event = payload.get(offset + 4..offset + 5 + body_len).ok_or(
                ProtocolError::InvalidPayload {
                    kind: "input event body",
                },
            )?;
            events.push((seq, InputEvent::decode(event)?));
            offset += 5 + body_len;
        }
        if offset != payload.len() {
            return Err(ProtocolError::InvalidPayload {
                kind: "input batch trailing bytes",
            });
        }
        Ok(Self { events })
    }
}

/// Host acknowledgement of input progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputAck {
    /// Highest sequence applied with no gap.
    pub highest_contiguous_seq: u32,
}

impl InputAck {
    /// Payload length in bytes.
    pub const LEN: usize = 4;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        self.highest_contiguous_seq.to_be_bytes().to_vec()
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
            highest_contiguous_seq: u32::from_be_bytes([
                payload[0], payload[1], payload[2], payload[3],
            ]),
        })
    }
}

/// Where the host-side cursor is, and which cached shape it uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorUpdate {
    /// Display stream.
    pub stream_id: u8,
    /// Shape id previously sent with a [`CursorShape`], or 0 for none.
    pub shape_id: u32,
    /// X in frame pixels, before hotspot adjustment.
    pub x: u16,
    /// Y in frame pixels.
    pub y: u16,
    /// Whether the host is drawing a cursor the person can move.
    pub visible: bool,
    /// Whether the cursor is confined to a region smaller than the display,
    /// which is what a game does when it takes the mouse for aiming.
    pub clipped: bool,
}

impl CursorUpdate {
    /// Payload length in bytes.
    pub const LEN: usize = 1 + 4 + 2 + 2 + 1 + 1;

    /// Whether the game has taken the mouse.
    #[must_use]
    pub fn captured(&self) -> bool {
        cursor_captured(self.visible, self.clipped)
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(self) -> Vec<u8> {
        packet(PacketType::CursorUpdate.wire_id(), 0, &self.encode())
    }

    /// Encodes the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(self.stream_id);
        out.extend_from_slice(&self.shape_id.to_be_bytes());
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.y.to_be_bytes());
        out.push(u8::from(self.visible));
        out.push(u8::from(self.clipped));
        out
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
            stream_id: payload[0],
            shape_id: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
            x: u16::from_be_bytes([payload[5], payload[6]]),
            y: u16::from_be_bytes([payload[7], payload[8]]),
            visible: payload[9] != 0,
            clipped: payload[10] != 0,
        })
    }
}

/// Whether the game has taken the mouse.
///
/// A first-person game hides the cursor and confines it to a region smaller
/// than the display when it takes the mouse for aiming. Both together are the
/// signal: a hidden cursor on its own is a full-screen video, and a confined
/// cursor on its own is a window edge.
///
/// The viewer uses this to lock the pointer without the person having to find a
/// toggle: in game mode, the next click into the video locks, and the pointer
/// comes back when the game gives the cursor up.
#[must_use]
pub const fn cursor_captured(visible: bool, clipped: bool) -> bool {
    !visible && clipped
}

/// One host cursor image, cached on the viewer by `shape_id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    /// Stable id for this session.
    pub shape_id: u32,
    /// Hotspot X inside the image.
    pub hotspot_x: u16,
    /// Hotspot Y inside the image.
    pub hotspot_y: u16,
    /// Image width, 1..=[`MAX_CURSOR_SIDE`].
    pub width: u16,
    /// Image height, 1..=[`MAX_CURSOR_SIDE`].
    pub height: u16,
    /// The host's backing scale, for a viewer on a different DPI.
    pub scale_percent: u16,
    /// [`CURSOR_FLAG_POSITION_ONLY`] / [`CURSOR_FLAG_VISIBLE`].
    pub flags: u8,
    /// Position X, for a position-only update.
    pub x: u16,
    /// Position Y, for a position-only update.
    pub y: u16,
    /// Premultiplied BGRA, `width * height * 4` bytes, unless position-only.
    pub pixels: Vec<u8>,
}

impl CursorShape {
    /// Fixed header length before the pixels.
    pub const HEADER_LEN: usize = 4 + 2 + 2 + 2 + 2 + 2 + 1 + 2 + 2;

    /// Encodes the payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::InvalidPayload`] when the size is outside the allowed
    /// range, the pixel length disagrees with it, or the frame would exceed the
    /// OYN1 payload limit.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        self.validate()?;
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.pixels.len());
        out.extend_from_slice(&self.shape_id.to_be_bytes());
        out.extend_from_slice(&self.hotspot_x.to_be_bytes());
        out.extend_from_slice(&self.hotspot_y.to_be_bytes());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.scale_percent.to_be_bytes());
        out.push(self.flags);
        out.extend_from_slice(&self.x.to_be_bytes());
        out.extend_from_slice(&self.y.to_be_bytes());
        out.extend_from_slice(&self.pixels);
        Ok(out)
    }

    /// The complete OYN1 packet.
    ///
    /// # Errors
    ///
    /// Propagates [`Self::encode`]'s validation.
    pub fn packet(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(packet(
            PacketType::CursorShape.wire_id(),
            0,
            &self.encode()?,
        ))
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError`] for a short header, a bad size, a hotspot outside the
    /// image, or a pixel length that disagrees with the size.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let header = payload
            .get(..Self::HEADER_LEN)
            .ok_or(ProtocolError::PayloadTooShort {
                kind: "cursorShape",
                needed: Self::HEADER_LEN,
                actual: payload.len(),
            })?;
        let hotspot_x = u16::from_be_bytes([header[4], header[5]]);
        let hotspot_y = u16::from_be_bytes([header[6], header[7]]);
        let width = u16::from_be_bytes([header[8], header[9]]);
        let height = u16::from_be_bytes([header[10], header[11]]);
        let scale_percent = u16::from_be_bytes([header[12], header[13]]);
        let flags = header[14];
        let x = u16::from_be_bytes([header[15], header[16]]);
        let y = u16::from_be_bytes([header[17], header[18]]);
        let pixel_bytes = payload.get(Self::HEADER_LEN..).unwrap_or_default();
        // Validate dimensions and exact pixel byte count BEFORE allocating a
        // Vec, preventing multi-MiB pre-allocation amplification on invalid
        // or POSITION_ONLY packets.
        Self::validate_parts(
            width,
            height,
            hotspot_x,
            hotspot_y,
            flags,
            pixel_bytes.len(),
        )?;
        Ok(Self {
            shape_id: u32::from_be_bytes([header[0], header[1], header[2], header[3]]),
            hotspot_x,
            hotspot_y,
            width,
            height,
            scale_percent,
            flags,
            x,
            y,
            pixels: pixel_bytes.to_vec(),
        })
    }

    fn validate_parts(
        width: u16,
        height: u16,
        hotspot_x: u16,
        hotspot_y: u16,
        flags: u8,
        pixels_len: usize,
    ) -> Result<(), ProtocolError> {
        if width == 0 || height == 0 {
            return Err(ProtocolError::InvalidPayload {
                kind: "cursorShape size",
            });
        }
        if width > MAX_CURSOR_SIDE || height > MAX_CURSOR_SIDE {
            return Err(ProtocolError::InvalidPayload {
                kind: "cursorShape too large",
            });
        }
        if hotspot_x >= width || hotspot_y >= height {
            return Err(ProtocolError::InvalidPayload {
                kind: "cursorShape hotspot",
            });
        }
        let position_only = flags & CURSOR_FLAG_POSITION_ONLY != 0;
        let expected = if position_only {
            0
        } else {
            usize::from(width)
                .checked_mul(usize::from(height))
                .and_then(|pixels| pixels.checked_mul(4))
                .ok_or(ProtocolError::InvalidPayload {
                    kind: "cursorShape size",
                })?
        };
        if pixels_len != expected {
            return Err(ProtocolError::InvalidPayload {
                kind: "cursorShape pixels",
            });
        }
        if Self::HEADER_LEN + expected > MAX_OYN1_PAYLOAD {
            return Err(ProtocolError::LengthExceedsMax(Self::HEADER_LEN + expected));
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        Self::validate_parts(
            self.width,
            self.height,
            self.hotspot_x,
            self.hotspot_y,
            self.flags,
            self.pixels.len(),
        )
    }
}

/// The `udpInput` capabilities object.
///
/// Version 1 carries kinds 0-3 (pointer, button, scroll, key). Version 2 adds
/// kinds 4 and 5 (relative motion and gamepad snapshots, Phase 3 plan 03). The
/// addition is backward compatible: a version 1 viewer never sends the new
/// kinds and a version 2 host still applies everything a version 1 viewer
/// sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UdpInputCapability {
    /// Protocol version.
    pub version: u8,
}

impl UdpInputCapability {
    /// The object this host sends.
    #[must_use]
    pub const fn current() -> Self {
        Self { version: 2 }
    }

    /// Whether this version carries the game input kinds (4 and 5).
    #[must_use]
    pub const fn has_game_input(self) -> bool {
        self.version >= 2
    }

    /// The JSON object.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({ "version": self.version })
    }
}

/// The `cursor` capabilities object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorCapability {
    /// Protocol version.
    pub version: u8,
    /// Largest cursor side the viewer can cache.
    pub max_side: u16,
}

impl CursorCapability {
    /// The object this host and viewer speak.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            version: 1,
            max_side: MAX_CURSOR_SIDE,
        }
    }

    /// The JSON object.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({ "version": self.version, "maxSide": self.max_side })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn sample_batch() -> InputBatch {
        InputBatch {
            events: alloc::vec![
                (
                    7,
                    InputEvent::Pointer {
                        stream_id: 0,
                        x: 640,
                        y: 360,
                        buttons: 1,
                    },
                ),
                (
                    8,
                    InputEvent::Button {
                        stream_id: 0,
                        button: 1,
                        down: true,
                    },
                ),
                (
                    9,
                    InputEvent::Scroll {
                        stream_id: 0,
                        dx: -2,
                        dy: 120,
                        precise: false,
                    },
                ),
                (
                    10,
                    InputEvent::Key {
                        keysym: 0x61,
                        hid_usage: 0x04,
                        down: true,
                    },
                ),
            ],
        }
    }

    #[test]
    fn input_batch_round_trips_and_pins_its_bytes() {
        let batch = sample_batch();
        let payload = batch.encode().unwrap();
        assert_eq!(
            payload,
            alloc::vec![
                0x04, // count
                0x00, 0x00, 0x00, 0x07, 0x00, 0x00, 0x02, 0x80, 0x01, 0x68, 0x01, 0x00, 0x00, 0x00,
                0x08, 0x01, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x09, 0x02, 0x00, 0xff, 0xfe, 0x00,
                0x78, 0x00, 0x00, 0x00, 0x00, 0x0a, 0x03, 0x00, 0x00, 0x00, 0x61, 0x00, 0x04, 0x01,
            ]
        );
        assert_eq!(InputBatch::decode(&payload).unwrap(), batch);
    }

    #[test]
    fn input_batch_rejects_malformed_payloads() {
        assert!(InputBatch::decode(&[]).is_err());
        // Count larger than the bytes present.
        assert!(InputBatch::decode(&[2, 0, 0, 0, 1, 0, 0, 1, 2, 3]).is_err());
        // Unknown kind.
        assert!(InputBatch::decode(&[1, 0, 0, 0, 1, 9]).is_err());
        // Trailing bytes.
        let mut payload = sample_batch().encode().unwrap();
        payload.push(0);
        assert!(InputBatch::decode(&payload).is_err());
        // More than the cap.
        assert!(
            InputBatch {
                events: (0..65)
                    .map(|seq| (
                        seq,
                        InputEvent::Button {
                            stream_id: 0,
                            button: 0,
                            down: true
                        }
                    ))
                    .collect(),
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn input_ack_is_four_bytes() {
        let ack = InputAck {
            highest_contiguous_seq: 0x0102_0304,
        };
        assert_eq!(ack.encode(), alloc::vec![1, 2, 3, 4]);
        assert_eq!(InputAck::decode(&[1, 2, 3, 4]).unwrap(), ack);
        assert!(InputAck::decode(&[1, 2, 3]).is_err());
    }

    #[test]
    fn cursor_update_round_trips_and_pins_its_bytes() {
        let update = CursorUpdate {
            stream_id: 1,
            shape_id: 0xdead_beef,
            x: 100,
            y: 200,
            visible: true,
            clipped: false,
        };
        assert_eq!(
            update.encode(),
            alloc::vec![1, 0xde, 0xad, 0xbe, 0xef, 0x00, 0x64, 0x00, 0xc8, 1, 0]
        );
        assert_eq!(CursorUpdate::decode(&update.encode()).unwrap(), update);
        assert!(!update.captured(), "a drawn cursor is not captured");
    }

    #[test]
    fn a_hidden_confined_cursor_is_captured() {
        let update = CursorUpdate {
            stream_id: 0,
            shape_id: 0,
            x: 0,
            y: 0,
            visible: false,
            clipped: true,
        };
        assert!(update.captured(), "the game has the mouse");
        assert_eq!(CursorUpdate::decode(&update.encode()).unwrap(), update);
        assert_eq!(update.packet()[4], 26, "cursorUpdate is type 26");
    }

    #[test]
    fn a_hidden_cursor_that_is_not_confined_is_not_captured() {
        // A full-screen video hides the cursor without taking the mouse.
        assert!(!cursor_captured(false, false));
        // A window edge confines it without hiding it.
        assert!(!cursor_captured(true, true));
        assert!(cursor_captured(false, true));
    }

    #[test]
    fn cursor_shape_round_trips_and_rejects_bad_geometry() {
        let shape = CursorShape {
            shape_id: 3,
            hotspot_x: 1,
            hotspot_y: 2,
            width: 4,
            height: 4,
            scale_percent: 200,
            flags: CURSOR_FLAG_VISIBLE,
            x: 10,
            y: 20,
            pixels: alloc::vec![0xAB; 4 * 4 * 4],
        };
        let payload = shape.encode().unwrap();
        assert_eq!(payload.len(), CursorShape::HEADER_LEN + 64);
        assert_eq!(CursorShape::decode(&payload).unwrap(), shape);
        let packet = shape.packet().unwrap();
        assert_eq!(packet[4], 27);

        // Hotspot outside the image.
        assert!(
            CursorShape {
                hotspot_x: 4,
                ..shape.clone()
            }
            .encode()
            .is_err()
        );
        // Pixel length disagrees with the size.
        assert!(
            CursorShape {
                pixels: alloc::vec![0; 12],
                ..shape.clone()
            }
            .encode()
            .is_err()
        );
        // Too large.
        assert!(
            CursorShape {
                width: 257,
                height: 1,
                hotspot_x: 0,
                pixels: alloc::vec![0; 257 * 4],
                ..shape.clone()
            }
            .encode()
            .is_err()
        );
        // A position-only update carries no pixels.
        let position_only = CursorShape {
            flags: CURSOR_FLAG_VISIBLE | CURSOR_FLAG_POSITION_ONLY,
            pixels: Vec::new(),
            ..shape
        };
        assert!(position_only.encode().is_ok());
    }

    #[test]
    fn capability_objects_have_the_documented_shape() {
        assert_eq!(
            UdpInputCapability::current().json().to_string(),
            r#"{"version":2}"#
        );
        assert!(UdpInputCapability::current().has_game_input());
        assert!(!UdpInputCapability { version: 1 }.has_game_input());
        assert_eq!(
            CursorCapability::current().json().to_string(),
            r#"{"maxSide":256,"version":1}"#
        );
    }

    #[test]
    fn relative_events_round_trip_and_pin_their_bytes() {
        let event = InputEvent::Relative {
            stream_id: 0,
            total_dx: -2,
            total_dy: 0x0102_0304,
            buttons: 0x05,
        };
        let batch = InputBatch {
            events: alloc::vec![(11, event)],
        };
        let payload = batch.encode().unwrap();
        assert_eq!(
            payload,
            alloc::vec![
                0x01, // count
                0x00, 0x00, 0x00, 0x0b, // seq 11
                0x04, // kind 4
                0x00, // stream 0
                0xff, 0xff, 0xff, 0xfe, // total_dx = -2
                0x01, 0x02, 0x03, 0x04, // total_dy
                0x05, // buttons
            ]
        );
        assert_eq!(InputBatch::decode(&payload).unwrap(), batch);
        assert_eq!(event.body_len(), 11);
    }

    #[test]
    fn gamepad_events_round_trip_and_pin_their_bytes() {
        let state = GamepadState {
            pad: 1,
            buttons: crate::gamepad::PAD_A,
            left_trigger: 0xffff,
            right_trigger: 0,
            left_stick_x: 1,
            left_stick_y: -1,
            right_stick_x: 0,
            right_stick_y: 0,
        };
        let batch = InputBatch {
            events: alloc::vec![(12, InputEvent::Gamepad { state })],
        };
        let payload = batch.encode().unwrap();
        assert_eq!(
            payload,
            alloc::vec![
                0x01, // count
                0x00, 0x00, 0x00, 0x0c, // seq 12
                0x05, // kind 5
                0x01, // pad
                0x00, 0x00, 0x10, 0x00, // buttons = PAD_A
                0xff, 0xff, // left trigger
                0x00, 0x00, // right trigger
                0x00, 0x01, // left stick x
                0xff, 0xff, // left stick y
                0x00, 0x00, // right stick x
                0x00, 0x00, // right stick y
            ]
        );
        assert_eq!(InputBatch::decode(&payload).unwrap(), batch);
        assert_eq!(
            InputEvent::Gamepad { state }.body_len(),
            1 + GamepadState::LEN
        );
    }

    #[test]
    fn game_input_kinds_reject_malformed_bodies() {
        // A relative body one byte short.
        assert!(InputBatch::decode(&[1, 0, 0, 0, 1, 4, 0, 0, 0, 0, 1, 0, 0, 0, 2]).is_err());
        // A gamepad body one byte short.
        let mut short = alloc::vec![1, 0, 0, 0, 1, 5];
        short.extend_from_slice(&[0; GamepadState::LEN - 1]);
        assert!(InputBatch::decode(&short).is_err());
        // A gamepad body with an unassigned button bit.
        let mut bad_bit = alloc::vec![1, 0, 0, 0, 1, 5, 0];
        bad_bit.extend_from_slice(&[0x00, 0x40, 0x00, 0x00]);
        bad_bit.extend_from_slice(&[0; 12]);
        assert!(InputBatch::decode(&bad_bit).is_err());
    }
}
