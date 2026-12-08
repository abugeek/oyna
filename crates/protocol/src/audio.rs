//! Audio payload framing and the audio-mode control value.
//!
//! The common 16-byte header is shared by PCM and Opus. Encoding `1` is
//! interleaved little-endian `i16` PCM; encoding `2` is `u16` length-prefixed
//! Opus packets. Everything else in OYN1 is big-endian, so the PCM body is the
//! one deliberate exception.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{HEADER_SIZE, MAGIC, PacketType};
use crate::wire::{read_u16, read_u32, read_u64};

/// Size of the common audio header before the body.
pub const AUDIO_HEADER_SIZE: usize = 16;
/// Audio encoding byte for signed 16-bit little-endian PCM.
pub const AUDIO_ENCODING_PCM: u8 = 1;
/// Audio encoding byte for Opus packets.
pub const AUDIO_ENCODING_OPUS: u8 = 2;

/// Audio state chosen by control 21 (PROTOCOL.md "Opus audio negotiation").
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioMode {
    Off = 0,
    Pcm = 1,
    Opus = 2,
}

impl AudioMode {
    /// Value 2 means Opus only when this host encodes it; any other non-zero
    /// value (including ones a future client may send) means PCM.
    #[must_use]
    pub const fn from_control(value: u32, host_encodes_opus: bool) -> Self {
        match value {
            0 => Self::Off,
            2 if host_encodes_opus => Self::Opus,
            _ => Self::Pcm,
        }
    }

    /// Map a payload encoding byte.
    #[must_use]
    pub const fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Pcm,
            2 => Self::Opus,
            _ => Self::Off,
        }
    }

    /// Lower-case name used in logs.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Pcm => "pcm",
            Self::Opus => "opus",
        }
    }
}

/// Audio encoding byte values.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioEncoding {
    Pcm = 1,
    Opus = 2,
}

impl AudioEncoding {
    /// Wire byte for this encoding.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown encodings.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Pcm),
            2 => Some(Self::Opus),
            _ => None,
        }
    }
}

impl TryFrom<u8> for AudioEncoding {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(ProtocolError::InvalidPayload {
            kind: "audio encoding",
        })
    }
}

impl From<AudioEncoding> for u8 {
    fn from(encoding: AudioEncoding) -> Self {
        encoding.wire_id()
    }
}

/// Decoded common audio header.
///
/// `encoding` is kept as a raw byte so a newer encoding is a payload-level
/// problem the receiver can drop, not a framing error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioHeader {
    pub pts_us: u64,
    pub sample_rate: u32,
    pub channels: u8,
    pub encoding: u8,
    /// Reserved for PCM; samples per Opus frame for encoding 2.
    pub parameter: u16,
}

impl AudioHeader {
    /// Parse the common 16-byte header.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 16 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < AUDIO_HEADER_SIZE {
            return Err(ProtocolError::PayloadTooShort {
                kind: "audio",
                needed: AUDIO_HEADER_SIZE,
                actual: payload.len(),
            });
        }
        Ok(Self {
            pts_us: read_u64(payload, 0).ok_or_else(|| short(payload))?,
            sample_rate: read_u32(payload, 8).ok_or_else(|| short(payload))?,
            channels: payload[12],
            encoding: payload[13],
            parameter: read_u16(payload, 14).ok_or_else(|| short(payload))?,
        })
    }

    /// Strict mapping from the encoding byte.
    ///
    /// # Errors
    ///
    /// `invalid_payload` for an encoding this crate does not name.
    pub fn audio_encoding(self) -> Result<AudioEncoding, ProtocolError> {
        AudioEncoding::try_from(self.encoding)
    }
}

/// Encode a PCM audio packet in a single allocation.
#[must_use]
pub fn audio_packet(pts_us: u64, sample_rate: u32, channels: u8, pcm: &[u8]) -> Vec<u8> {
    let payload_len = AUDIO_HEADER_SIZE + pcm.len();
    let mut out = Vec::with_capacity(HEADER_SIZE + payload_len);
    out.extend_from_slice(&MAGIC);
    out.push(PacketType::Audio.wire_id());
    out.push(0);
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&u32::try_from(payload_len).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(&pts_us.to_be_bytes());
    out.extend_from_slice(&sample_rate.to_be_bytes());
    out.push(channels);
    out.push(AUDIO_ENCODING_PCM);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(pcm);
    out
}

/// OYN1 type 13 with encoding 2: the audio header with the samples per frame
/// in bytes 14-15, then `u16` length-prefixed Opus packets, encoded in a single
/// allocation.
#[must_use]
pub fn opus_audio_packet(
    pts_us: u64,
    sample_rate: u32,
    channels: u8,
    samples_per_frame: u16,
    frames: &[&[u8]],
) -> Vec<u8> {
    let body: usize = frames
        .iter()
        .map(|frame| 2 + frame.len().min(usize::from(u16::MAX)))
        .sum();
    let payload_len = AUDIO_HEADER_SIZE + body;
    let mut out = Vec::with_capacity(HEADER_SIZE + payload_len);
    out.extend_from_slice(&MAGIC);
    out.push(PacketType::Audio.wire_id());
    out.push(0);
    out.extend_from_slice(&[0u8; 6]);
    out.extend_from_slice(&u32::try_from(payload_len).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(&pts_us.to_be_bytes());
    out.extend_from_slice(&sample_rate.to_be_bytes());
    out.push(channels);
    out.push(AUDIO_ENCODING_OPUS);
    out.extend_from_slice(&samples_per_frame.to_be_bytes());
    for frame in frames {
        let clamped_len = frame.len().min(usize::from(u16::MAX));
        out.extend_from_slice(&u16::try_from(clamped_len).unwrap_or(u16::MAX).to_be_bytes());
        out.extend_from_slice(frame.get(..clamped_len).unwrap_or_default());
    }
    out
}

/// Split an Opus body into its length-prefixed packets.
///
/// A truncated prefix or a frame that runs past the payload is a payload-level
/// error; the caller drops the audio packet and keeps the connection.
///
/// # Errors
///
/// `payload_too_short` when the body ends inside a prefix or a frame.
pub fn opus_frames(payload: &[u8]) -> Result<Vec<&[u8]>, ProtocolError> {
    let body = payload
        .get(AUDIO_HEADER_SIZE..)
        .ok_or(ProtocolError::PayloadTooShort {
            kind: "audio",
            needed: AUDIO_HEADER_SIZE,
            actual: payload.len(),
        })?;
    let mut frames = Vec::new();
    let mut offset = 0;
    while offset < body.len() {
        let length = body
            .get(offset..offset + 2)
            .ok_or(ProtocolError::PayloadTooShort {
                kind: "audio opus prefix",
                needed: offset + 2,
                actual: body.len(),
            })?;
        let length_bytes: [u8; 2] = length
            .try_into()
            .map_err(|_| ProtocolError::InvalidPayload { kind: "audio opus" })?;
        let length = usize::from(u16::from_be_bytes(length_bytes));
        let start = offset + 2;
        let end = start
            .checked_add(length)
            .ok_or(ProtocolError::InvalidPayload { kind: "audio opus" })?;
        let frame = body.get(start..end).ok_or(ProtocolError::PayloadTooShort {
            kind: "audio opus frame",
            needed: end,
            actual: body.len(),
        })?;
        frames.push(frame);
        offset = end;
    }
    Ok(frames)
}

fn short(payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind: "audio",
        needed: AUDIO_HEADER_SIZE,
        actual: payload.len(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    #[test]
    fn audio_control_keeps_older_clients_on_pcm() {
        assert_eq!(AudioMode::from_control(0, true), AudioMode::Off);
        assert_eq!(AudioMode::from_control(1, true), AudioMode::Pcm);
        assert_eq!(AudioMode::from_control(2, true), AudioMode::Opus);
        assert_eq!(AudioMode::from_control(2, false), AudioMode::Pcm);
        assert_eq!(AudioMode::from_control(7, true), AudioMode::Pcm);
        for mode in [AudioMode::Off, AudioMode::Pcm, AudioMode::Opus] {
            assert_eq!(AudioMode::from_u8(mode as u8), mode);
        }
        assert_eq!(AudioMode::Off.name(), "off");
        assert_eq!(AudioMode::Pcm.name(), "pcm");
        assert_eq!(AudioMode::Opus.name(), "opus");
    }

    #[test]
    fn pcm_packet_matches_the_vector() {
        let pcm = [0x01u8, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00];
        let frame = audio_packet(1_000_000, 48_000, 2, &pcm);
        let expected = crate::vectors::decode_hex(
            "4f594e310d000000000000000000001800000000000f42400000bb80020100000100020003000400",
        )
        .expect("hex");
        assert_eq!(frame, expected);
    }

    #[test]
    fn opus_packet_matches_the_vector() {
        let frame = opus_audio_packet(1_000, 48_000, 2, 960, &[&[0xFC, 1, 2], &[0xFC]]);
        let expected = crate::vectors::decode_hex(
            "4f594e310d000000000000000000001800000000000003e80000bb80020203c00003fc01020001fc",
        )
        .expect("hex");
        assert_eq!(frame, expected);
        let header = AudioHeader::decode(&frame[HEADER_SIZE..]).expect("header");
        assert_eq!(header.pts_us, 1_000);
        assert_eq!(header.sample_rate, 48_000);
        assert_eq!(header.channels, 2);
        assert_eq!(header.parameter, 960);
        assert_eq!(header.audio_encoding(), Ok(AudioEncoding::Opus));
        let frames = opus_frames(&frame[HEADER_SIZE..]).expect("frames");
        assert_eq!(frames, vec![&[0xFC, 1, 2][..], &[0xFC][..]]);
    }

    #[test]
    fn empty_pcm_header_is_parsed_but_the_body_is_empty() {
        let payload = crate::vectors::decode_hex("00000000000000070000bb8002010000").expect("hex");
        let header = AudioHeader::decode(&payload).expect("header");
        assert_eq!(header.pts_us, 7);
        assert_eq!(header.encoding, AUDIO_ENCODING_PCM);
        assert_eq!(payload.len(), AUDIO_HEADER_SIZE);
    }

    #[test]
    fn short_audio_and_truncated_opus_frames_are_rejected() {
        assert_eq!(
            AudioHeader::decode(&[0; 15]),
            Err(ProtocolError::PayloadTooShort {
                kind: "audio",
                needed: 16,
                actual: 15
            })
        );
        let mut payload = vec![0u8; AUDIO_HEADER_SIZE + 3];
        payload[AUDIO_HEADER_SIZE] = 0;
        payload[AUDIO_HEADER_SIZE + 1] = 9;
        assert!(opus_frames(&payload).is_err());
    }

    #[test]
    fn unknown_audio_encoding_is_a_payload_error() {
        let mut payload = [0u8; AUDIO_HEADER_SIZE];
        payload[13] = 7;
        let header = AudioHeader::decode(&payload).expect("header");
        assert_eq!(
            header.audio_encoding(),
            Err(ProtocolError::InvalidPayload {
                kind: "audio encoding"
            })
        );
    }
}
