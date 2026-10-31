//! Timing and pong codecs.
//!
//! `timing` starts with the same 24 bytes it always had and may grow to 40 or
//! 80 bytes with per-frame stages and a one-second window. `pong` is always 24
//! bytes; a client that needs RTT ignores anything shorter.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Minimum `timing` payload: PTS, capture time, and send time.
pub const TIMING_MIN_PAYLOAD: usize = 24;
/// `pong` payload length.
pub const PONG_PAYLOAD: usize = 24;

/// First 24 bytes of a `timing` packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingSample {
    pub pts_us: u32,
    pub capture_host_us: u64,
    pub send_host_us: u64,
    /// Legacy capture-to-send estimate at offset 20.
    pub encode_us: u32,
}

impl TimingSample {
    /// Parse the first 24 bytes; longer stage/window tails are ignored.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 24 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < TIMING_MIN_PAYLOAD {
            return Err(ProtocolError::PayloadTooShort {
                kind: "timing",
                needed: TIMING_MIN_PAYLOAD,
                actual: payload.len(),
            });
        }
        Ok(Self {
            pts_us: read_u32(payload, 0).ok_or_else(|| short(payload))?,
            capture_host_us: read_u64(payload, 4).ok_or_else(|| short(payload))?,
            send_host_us: read_u64(payload, 12).ok_or_else(|| short(payload))?,
            encode_us: read_u32(payload, 20).ok_or_else(|| short(payload))?,
        })
    }

    /// Encode the 24-byte form.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(TIMING_MIN_PAYLOAD);
        payload.extend_from_slice(&self.pts_us.to_be_bytes());
        payload.extend_from_slice(&self.capture_host_us.to_be_bytes());
        payload.extend_from_slice(&self.send_host_us.to_be_bytes());
        payload.extend_from_slice(&self.encode_us.to_be_bytes());
        payload
    }
}

/// Encode a 24-byte `timing` frame.
#[must_use]
pub fn timing_packet(
    pts_us: u32,
    capture_host_us: u64,
    send_host_us: u64,
    encode_us: u32,
) -> Vec<u8> {
    packet(
        PacketType::Timing.wire_id(),
        0,
        &TimingSample {
            pts_us,
            capture_host_us,
            send_host_us,
            encode_us,
        }
        .encode(),
    )
}

/// Decoded `pong` payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pong {
    pub client_send_us: u64,
    pub host_recv_us: u64,
    pub host_send_us: u64,
}

impl Pong {
    /// Parse a pong payload.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 24 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < PONG_PAYLOAD {
            return Err(ProtocolError::PayloadTooShort {
                kind: "pong",
                needed: PONG_PAYLOAD,
                actual: payload.len(),
            });
        }
        Ok(Self {
            client_send_us: read_u64(payload, 0).ok_or_else(|| short_pong(payload))?,
            host_recv_us: read_u64(payload, 8).ok_or_else(|| short_pong(payload))?,
            host_send_us: read_u64(payload, 16).ok_or_else(|| short_pong(payload))?,
        })
    }

    /// Historical `Option` parser used by metrics code.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Encode the 24-byte payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(PONG_PAYLOAD);
        payload.extend_from_slice(&self.client_send_us.to_be_bytes());
        payload.extend_from_slice(&self.host_recv_us.to_be_bytes());
        payload.extend_from_slice(&self.host_send_us.to_be_bytes());
        payload
    }
}

/// Encode a `pong` frame.
#[must_use]
pub fn pong_packet(client_send_us: u64, host_recv_us: u64, host_send_us: u64) -> Vec<u8> {
    packet(
        PacketType::Pong.wire_id(),
        0,
        &Pong {
            client_send_us,
            host_recv_us,
            host_send_us,
        }
        .encode(),
    )
}

fn short(payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind: "timing",
        needed: TIMING_MIN_PAYLOAD,
        actual: payload.len(),
    }
}

fn short_pong(payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind: "pong",
        needed: PONG_PAYLOAD,
        actual: payload.len(),
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn timing_matches_the_24_byte_vector() {
        let frame = timing_packet(1_000, 2_000_000, 3_000_000, 250);
        assert_eq!(
            frame,
            crate::vectors::decode_hex(
                "4f594e310b0000000000000000000018000003e800000000001e848000000000002dc6c0000000fa"
            )
            .expect("hex")
        );
        let sample = TimingSample::decode(&frame[16..]).expect("timing");
        assert_eq!(sample.pts_us, 1_000);
        assert_eq!(sample.capture_host_us, 2_000_000);
        assert_eq!(sample.send_host_us, 3_000_000);
        assert_eq!(sample.encode_us, 250);
    }

    #[test]
    fn timing_ignores_the_stage_and_window_tail() {
        let frame = crate::vectors::decode_hex(
            "4f594e310b0000000000000000000050000003e800000000001e848000000000002dc6c0000000fa0000038400000dac0000007800000000000003e80000044c000004b000000fa0000010cc00001130000000c8000000dc000000f00000003a",
        )
        .expect("hex");
        let sample = TimingSample::decode(&frame[16..]).expect("timing");
        assert_eq!(sample.pts_us, 1_000);
        assert_eq!(sample.encode_us, 250);
    }

    #[test]
    fn pong_matches_the_vector() {
        let frame = pong_packet(1, 2, 3);
        assert_eq!(
            frame,
            crate::vectors::decode_hex(
                "4f594e31080000000000000000000018000000000000000100000000000000020000000000000003"
            )
            .expect("hex")
        );
        let pong = Pong::decode(&frame[16..]).expect("pong");
        assert_eq!(pong.client_send_us, 1);
        assert_eq!(pong.host_recv_us, 2);
        assert_eq!(pong.host_send_us, 3);
        assert_eq!(pong.encode(), frame[16..].to_vec());
    }

    #[test]
    fn short_timing_and_pong_are_rejected() {
        assert!(TimingSample::decode(&[0; 23]).is_err());
        assert!(Pong::decode(&[0; 23]).is_err());
        assert!(Pong::parse(&[0; 8]).is_none());
    }
}
