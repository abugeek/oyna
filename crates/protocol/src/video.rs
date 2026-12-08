//! `video` payload prefix: presentation time and the keyframe flag.
//!
//! The 12-byte prefix is followed by one Annex-B access unit (H.264/HEVC) or
//! one AV1 temporal unit. The payload flag byte is authoritative; the header
//! flag mirrors it for logging and older readers.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::capabilities::VIDEO_FLAG_KEYFRAME;
use crate::header::{HEADER_SIZE, MAGIC, PacketType};

/// Size of the video payload prefix before the access unit.
pub const VIDEO_HEADER_SIZE: usize = 12;

/// Decoded video payload prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoHeader {
    pub pts_us: u64,
    pub keyframe: bool,
}

impl VideoHeader {
    /// Parse the 12-byte prefix.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 12 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < VIDEO_HEADER_SIZE {
            return Err(ProtocolError::PayloadTooShort {
                kind: "video",
                needed: VIDEO_HEADER_SIZE,
                actual: payload.len(),
            });
        }
        let pts = payload
            .get(0..8)
            .and_then(|slice| <[u8; 8]>::try_from(slice).ok())
            .ok_or(ProtocolError::InvalidPayload { kind: "video" })?;
        Ok(Self {
            pts_us: u64::from_be_bytes(pts),
            keyframe: payload[8] & VIDEO_FLAG_KEYFRAME != 0,
        })
    }

    /// Encode the 12-byte prefix.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(VIDEO_HEADER_SIZE);
        payload.extend_from_slice(&self.pts_us.to_be_bytes());
        payload.push(if self.keyframe {
            VIDEO_FLAG_KEYFRAME
        } else {
            0
        });
        payload.extend_from_slice(&[0, 0, 0]);
        payload
    }
}

/// Decoded video frame borrowing the access unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoFrame<'a> {
    pub header: VideoHeader,
    pub data: &'a [u8],
}

impl<'a> VideoFrame<'a> {
    /// Parse a video payload.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 12 bytes.
    pub fn decode(payload: &'a [u8]) -> Result<Self, ProtocolError> {
        let header = VideoHeader::decode(payload)?;
        let data = payload
            .get(VIDEO_HEADER_SIZE..)
            .ok_or(ProtocolError::PayloadTooShort {
                kind: "video",
                needed: VIDEO_HEADER_SIZE,
                actual: payload.len(),
            })?;
        Ok(Self { header, data })
    }
}

/// Encode a complete `video` frame in a single allocation without copying the
/// access unit twice.
#[must_use]
pub fn video_packet(pts_us: u64, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let flags = if keyframe { VIDEO_FLAG_KEYFRAME } else { 0 };
    let payload_len = VIDEO_HEADER_SIZE + data.len();
    let mut out = Vec::with_capacity(HEADER_SIZE + payload_len);
    out.extend_from_slice(&MAGIC);
    out.push(PacketType::Video.wire_id());
    out.push(flags);
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&u32::try_from(payload_len).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(&pts_us.to_be_bytes());
    out.push(flags);
    out.extend_from_slice(&[0, 0, 0]);
    out.extend_from_slice(data);
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    #[test]
    fn keyframe_video_matches_the_vector() {
        let frame = video_packet(1_234_567, true, &[0, 0, 0, 1, 0x67, 0x42]);
        assert_eq!(
            frame,
            crate::vectors::decode_hex(
                "4f594e31030100000000000000000012000000000012d68701000000000000016742"
            )
            .expect("hex")
        );
        let video = VideoFrame::decode(&frame[HEADER_SIZE..]).expect("video");
        assert_eq!(video.header.pts_us, 1_234_567);
        assert!(video.header.keyframe);
        assert_eq!(video.data, &[0, 0, 0, 1, 0x67, 0x42]);
        assert_eq!(
            video.header.encode(),
            frame[HEADER_SIZE..VIDEO_HEADER_SIZE + HEADER_SIZE]
        );
    }

    #[test]
    fn payload_flag_is_authoritative() {
        let mut payload = [0u8; VIDEO_HEADER_SIZE];
        payload[8] = VIDEO_FLAG_KEYFRAME;
        let header = VideoHeader::decode(&payload).expect("header");
        assert!(header.keyframe);
        payload[8] = 0;
        assert!(!VideoHeader::decode(&payload).expect("header").keyframe);
    }

    #[test]
    fn short_video_payloads_are_rejected() {
        assert!(VideoHeader::decode(&[0; 11]).is_err());
        assert!(VideoFrame::decode(&[0; 11]).is_err());
    }
}
