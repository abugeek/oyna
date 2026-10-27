//! OrchardStream Wire Protocol, Packet Framing & Quality Modes

use bytes::{BufMut, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("Invalid packet magic: {0:?}")]
    InvalidMagic([u8; 4]),
    #[error("Payload too short for header: {0} bytes")]
    PayloadTooShort(usize),
    #[error("Serialization error: {0}")]
    Serialization(String),
}

pub const STREAM_MAGIC: [u8; 4] = *b"OPST";
pub const HEADER_SIZE: usize = 13; // magic: 4 + type: 1 + seq: 4 + len: 4

/// User-selectable streaming quality profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StreamingQualityMode {
    /// 4:4:4 bit-exact Zstd/LZ4 tile streaming optimized for code, IDEs, and CAD.
    UltraText,
    /// 60fps hardware video + 120ms automatic lossless text refinement on stationary tiles.
    #[default]
    BalancedAdaptive,
    /// 120Hz/144Hz ultra-low latency motion video.
    HighFramerate,
    /// 1-to-many LAN UDP Multicast broadcast with Forward Error Correction (FEC).
    LanBroadcast,
}

/// Supported hardware and software video codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    ZstdLossless,
}

/// Identifiers for packet payload types.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketType {
    Control = 1,
    VideoFrame = 2,
    LosslessTile = 3,
    Audio = 4,
    FecParity = 5,
}

impl TryFrom<u8> for PacketType {
    type Error = ProtocolError;

    fn try_from(val: u8) -> Result<Self, Self::Error> {
        match val {
            1 => Ok(Self::Control),
            2 => Ok(Self::VideoFrame),
            3 => Ok(Self::LosslessTile),
            4 => Ok(Self::Audio),
            5 => Ok(Self::FecParity),
            _ => Err(ProtocolError::Serialization(format!(
                "Unknown packet type: {val}"
            ))),
        }
    }
}

/// Packet header prepended to every OrchardStream network frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub packet_type: PacketType,
    pub sequence: u32,
    pub payload_len: u32,
}

impl PacketHeader {
    pub fn write_to(&self, buf: &mut BytesMut) {
        buf.put_slice(&STREAM_MAGIC);
        buf.put_u8(self.packet_type as u8);
        buf.put_u32(self.sequence);
        buf.put_u32(self.payload_len);
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HEADER_SIZE {
            return Err(ProtocolError::PayloadTooShort(bytes.len()));
        }
        let magic_bytes = bytes
            .get(0..4)
            .ok_or(ProtocolError::PayloadTooShort(bytes.len()))?;
        let magic_array: [u8; 4] = magic_bytes
            .try_into()
            .map_err(|_| ProtocolError::PayloadTooShort(bytes.len()))?;
        if magic_array != STREAM_MAGIC {
            return Err(ProtocolError::InvalidMagic(magic_array));
        }

        let packet_type = PacketType::try_from(
            *bytes
                .get(4)
                .ok_or(ProtocolError::PayloadTooShort(bytes.len()))?,
        )?;
        let sequence = u32::from_be_bytes(
            bytes
                .get(5..9)
                .ok_or(ProtocolError::PayloadTooShort(bytes.len()))?
                .try_into()
                .map_err(|_| ProtocolError::PayloadTooShort(bytes.len()))?,
        );
        let payload_len = u32::from_be_bytes(
            bytes
                .get(9..13)
                .ok_or(ProtocolError::PayloadTooShort(bytes.len()))?
                .try_into()
                .map_err(|_| ProtocolError::PayloadTooShort(bytes.len()))?,
        );

        Ok(Self {
            packet_type,
            sequence,
            payload_len,
        })
    }
}

/// Bi-directional control and input messages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ControlMessage {
    Hello {
        client_name: String,
        quality_mode: StreamingQualityMode,
    },
    Welcome {
        server_name: String,
        width: u16,
        height: u16,
        fps: u32,
        chosen_codec: VideoCodec,
    },
    PointerInput {
        button_mask: u8,
        x: u16,
        y: u16,
    },
    KeyInput {
        down: bool,
        keysym: u32,
    },
    QoSFeedback {
        rtt_ms: f64,
        decode_time_ms: f64,
        packet_loss_pct: f32,
        fps: u32,
    },
    Ping {
        timestamp_us: u64,
    },
    Pong {
        timestamp_us: u64,
    },
    FileChunk {
        transfer_id: u32,
        file_name: String,
        offset: u64,
        total_bytes: u64,
        data: Vec<u8>,
        is_last: bool,
    },
}

/// A lossless text/UI refinement tile packet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LosslessTilePacket {
    pub frame_id: u64,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub compressed_tile: Vec<u8>,
}

/// A motion video frame packet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoFramePacket {
    pub frame_id: u64,
    pub is_keyframe: bool,
    pub codec: VideoCodec,
    pub timestamp_us: u64,
    pub data: Vec<u8>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn test_packet_header_roundtrip() {
        let hdr = PacketHeader {
            packet_type: PacketType::VideoFrame,
            sequence: 42,
            payload_len: 2048,
        };

        let mut buf = BytesMut::new();
        hdr.write_to(&mut buf);
        assert_eq!(buf.len(), HEADER_SIZE);

        let parsed = PacketHeader::parse(&buf).expect("parse header");
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn test_control_message_serialization() {
        let msg = ControlMessage::Hello {
            client_name: "MacBookPro".to_string(),
            quality_mode: StreamingQualityMode::UltraText,
        };

        let json = serde_json::to_string(&msg).expect("serialize");
        let parsed: ControlMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, msg);
    }
}
