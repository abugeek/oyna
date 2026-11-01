//! Multi-display streams: one session, one capture pipeline per Mac display.
//!
//! Plan 16. Stream 0 is the session's own hello/ack stream and its bytes do not
//! change. A viewer that sees the `multiDisplay` capability may open up to
//! three more streams (ids 1..3) with [`StreamOpen`], one per host display, and
//! closes them with [`StreamClose`]. Each stream gets its own OYN2 session id
//! and its own media keys, derived from the session's TLS exporter with a
//! per-stream label, so two streams can never share a nonce space.
//!
//! Payload layouts (big-endian, fixed size except where noted):
//!
//! | type | name | fields |
//! |---|---|---|
//! | 31 | `streamOpen` | `stream_id u8`, `display_id u32`, `width u16`, `height u16`, `fps u16`, `bitrate_kbps u32`, `codec_mask u8`, `udp_port u16` |
//! | 32 | `streamAck` | `stream_id u8`, `status u8`, `codec u8`, `width u16`, `height u16`, `opv2_session_id u32` |
//! | 33 | `streamClose` | `stream_id u8`, `reason u8` |

use alloc::vec::Vec;

use crate::header::PacketType;
use crate::{ProtocolError, packet};

/// Stream 0 is the session itself; the first extra stream is 1.
pub const FIRST_EXTRA_STREAM: u8 = 1;
/// Most extra streams a session may open (the plan's `max`).
pub const MAX_EXTRA_STREAMS: u8 = 3;

/// An extra-stream request from the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOpen {
    /// 1..=3.
    pub stream_id: u8,
    /// The host display this stream should capture.
    pub display_id: u32,
    /// Requested capture width in pixels.
    pub width: u16,
    /// Requested capture height in pixels.
    pub height: u16,
    /// Requested frame rate.
    pub fps: u16,
    /// Requested bitrate ceiling in kbps.
    pub bitrate_kbps: u32,
    /// Bit mask of codecs the viewer can decode (bit 0 H.264, bit 1 HEVC).
    pub codec_mask: u8,
    /// The viewport's UDP port for this stream's OYN2 receiver.
    pub udp_port: u16,
}

impl StreamOpen {
    /// Payload length in bytes.
    pub const LEN: usize = 1 + 4 + 2 + 2 + 2 + 4 + 1 + 2;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(self.stream_id);
        out.extend_from_slice(&self.display_id.to_be_bytes());
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.fps.to_be_bytes());
        out.extend_from_slice(&self.bitrate_kbps.to_be_bytes());
        out.push(self.codec_mask);
        out.extend_from_slice(&self.udp_port.to_be_bytes());
        out
    }

    /// Decodes a payload, rejecting an out-of-range stream id.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Malformed`] for a wrong length or a stream id outside
    /// 1..=3.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        let stream_id = payload[0];
        if !(FIRST_EXTRA_STREAM..=MAX_EXTRA_STREAMS).contains(&stream_id) {
            return Err(ProtocolError::InvalidPayload {
                kind: "streamOpen stream id",
            });
        }
        Ok(Self {
            stream_id,
            display_id: u32::from_be_bytes([payload[1], payload[2], payload[3], payload[4]]),
            width: u16::from_be_bytes([payload[5], payload[6]]),
            height: u16::from_be_bytes([payload[7], payload[8]]),
            fps: u16::from_be_bytes([payload[9], payload[10]]),
            bitrate_kbps: u32::from_be_bytes([payload[11], payload[12], payload[13], payload[14]]),
            codec_mask: payload[15],
            udp_port: u16::from_be_bytes([payload[16], payload[17]]),
        })
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::StreamOpen.wire_id(), 0, &self.encode())
    }
}

/// The host's answer to [`StreamOpen`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamAck {
    /// 1..=3.
    pub stream_id: u8,
    /// [`StreamStatus`].
    pub status: u8,
    /// The codec actually chosen, or 0 when the stream was refused.
    pub codec: u8,
    /// Negotiated width, or 0 when the stream was refused.
    pub width: u16,
    /// Negotiated height.
    pub height: u16,
    /// The OYN2 session id this stream's media uses.
    pub opv2_session_id: u32,
}

/// Why a stream request succeeded or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamStatus {
    /// The stream is running.
    Ok = 0,
    /// Every stream slot is in use.
    Busy = 1,
    /// The host has no such display (unplugged, or never existed).
    NoDisplay = 2,
    /// The request was malformed or unsupported (codec, size, fps).
    BadRequest = 3,
}

impl StreamStatus {
    /// Maps a wire byte; unknown values are `BadRequest` so an old viewer never
    /// treats a new failure as success.
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            0 => Self::Ok,
            1 => Self::Busy,
            2 => Self::NoDisplay,
            _ => Self::BadRequest,
        }
    }
}

impl StreamAck {
    /// Payload length in bytes.
    pub const LEN: usize = 1 + 1 + 1 + 2 + 2 + 4;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(self.stream_id);
        out.push(self.status);
        out.push(self.codec);
        out.extend_from_slice(&self.width.to_be_bytes());
        out.extend_from_slice(&self.height.to_be_bytes());
        out.extend_from_slice(&self.opv2_session_id.to_be_bytes());
        out
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Malformed`] for a wrong length or stream id.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        let stream_id = payload[0];
        if !(FIRST_EXTRA_STREAM..=MAX_EXTRA_STREAMS).contains(&stream_id) {
            return Err(ProtocolError::InvalidPayload {
                kind: "streamAck stream id",
            });
        }
        Ok(Self {
            stream_id,
            status: payload[1],
            codec: payload[2],
            width: u16::from_be_bytes([payload[3], payload[4]]),
            height: u16::from_be_bytes([payload[5], payload[6]]),
            opv2_session_id: u32::from_be_bytes([payload[7], payload[8], payload[9], payload[10]]),
        })
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::StreamAck.wire_id(), 0, &self.encode())
    }
}

/// Either side closing one extra stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamClose {
    /// 1..=3.
    pub stream_id: u8,
    /// [`StreamCloseReason`].
    pub reason: u8,
}

/// Why one stream ended while the session stays up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamCloseReason {
    /// The viewer closed the window.
    Closed = 0,
    /// The display was unplugged or the session switched away from it.
    Gone = 1,
    /// The link could not carry the stream (background streams pause first).
    WeakLink = 2,
    /// A capture or encode failure.
    Error = 3,
}

impl StreamCloseReason {
    /// Maps a wire byte; unknown values are `Error` (the conservative reading).
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            0 => Self::Closed,
            1 => Self::Gone,
            2 => Self::WeakLink,
            _ => Self::Error,
        }
    }
}

impl StreamClose {
    /// Payload length in bytes.
    pub const LEN: usize = 2;

    /// Encodes the payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        alloc::vec![self.stream_id, self.reason]
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// [`ProtocolError::Malformed`] for a wrong length or stream id.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() != Self::LEN {
            return Err(ProtocolError::PayloadLengthMismatch {
                expected: Self::LEN,
                actual: payload.len(),
            });
        }
        let stream_id = payload[0];
        if !(FIRST_EXTRA_STREAM..=MAX_EXTRA_STREAMS).contains(&stream_id) {
            return Err(ProtocolError::InvalidPayload {
                kind: "streamClose stream id",
            });
        }
        Ok(Self {
            stream_id,
            reason: payload[1],
        })
    }

    /// The complete OYN1 packet.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::StreamClose.wire_id(), 0, &self.encode())
    }
}

/// The `multiDisplay` object in the capabilities JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MultiDisplayCapability {
    /// Protocol version.
    pub version: u8,
    /// Most extra streams a viewer may open.
    pub max: u8,
}

impl MultiDisplayCapability {
    /// The capability for this host: three extra streams (plan 16).
    #[must_use]
    pub const fn current() -> Self {
        Self {
            version: 1,
            max: MAX_EXTRA_STREAMS,
        }
    }

    /// The JSON object, with the key order the document uses.
    #[must_use]
    pub fn json(self) -> serde_json::Value {
        serde_json::json!({ "version": self.version, "max": self.max })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn stream_open_round_trips_and_pins_its_bytes() {
        let open = StreamOpen {
            stream_id: 2,
            display_id: 0xdead_beef,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 12_000,
            codec_mask: 0b11,
            udp_port: 52_100,
        };
        let payload = open.encode();
        assert_eq!(payload.len(), StreamOpen::LEN);
        assert_eq!(
            payload,
            alloc::vec![
                0x02, 0xde, 0xad, 0xbe, 0xef, 0x0a, 0x00, 0x05, 0xa0, 0x00, 0x3c, 0x00, 0x00, 0x2e,
                0xe0, 0x03, 0xcb, 0x84,
            ]
        );
        assert_eq!(StreamOpen::decode(&payload).unwrap(), open);
        // The packet is a normal OYN1 frame of type 31.
        let packet = open.packet();
        assert_eq!(&packet[..4], b"OYN1");
        assert_eq!(packet[4], 31);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            18
        );
    }

    #[test]
    fn stream_ack_round_trips_and_pins_its_bytes() {
        let ack = StreamAck {
            stream_id: 1,
            status: StreamStatus::Ok as u8,
            codec: 1,
            width: 2560,
            height: 1440,
            opv2_session_id: 0x0102_0304,
        };
        let payload = ack.encode();
        assert_eq!(
            payload,
            alloc::vec![1, 0, 1, 0x0a, 0x00, 0x05, 0xa0, 1, 2, 3, 4]
        );
        assert_eq!(StreamAck::decode(&payload).unwrap(), ack);
    }

    #[test]
    fn stream_close_round_trips_and_pins_its_bytes() {
        let close = StreamClose {
            stream_id: 3,
            reason: StreamCloseReason::Gone as u8,
        };
        assert_eq!(close.encode(), alloc::vec![3, 1]);
        assert_eq!(StreamClose::decode(&[3, 1]).unwrap(), close);
    }

    #[test]
    fn stream_zero_and_four_are_refused() {
        // Stream 0 is the session itself and must never appear in these packets.
        assert!(StreamOpen::decode(&[0; StreamOpen::LEN]).is_err());
        assert!(StreamClose::decode(&[0, 0]).is_err());
        assert!(StreamClose::decode(&[4, 0]).is_err());
        let mut ack = [0u8; StreamAck::LEN];
        ack[0] = 4;
        assert!(StreamAck::decode(&ack).is_err());
    }

    #[test]
    fn wrong_lengths_are_refused() {
        assert!(StreamOpen::decode(&[1; StreamOpen::LEN - 1]).is_err());
        assert!(StreamOpen::decode(&[1; StreamOpen::LEN + 1]).is_err());
        assert!(StreamAck::decode(&[1; 3]).is_err());
        assert!(StreamClose::decode(&[1]).is_err());
        assert!(StreamClose::decode(&[1, 0, 0]).is_err());
    }

    #[test]
    fn unknown_statuses_read_as_failure() {
        assert_eq!(StreamStatus::from_wire(0), StreamStatus::Ok);
        for status in [1, 2, 9, 255] {
            assert_ne!(StreamStatus::from_wire(status), StreamStatus::Ok);
        }
        assert_eq!(StreamStatus::from_wire(2), StreamStatus::NoDisplay);
        assert_eq!(StreamCloseReason::from_wire(99), StreamCloseReason::Error);
    }

    #[test]
    fn capability_object_has_the_documented_shape() {
        assert_eq!(
            MultiDisplayCapability::current().json().to_string(),
            r#"{"max":3,"version":1}"#
        );
    }
}
