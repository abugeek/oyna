//! OYN2 packet framing.
//!
//! All integers are big-endian. A video datagram is exactly
//! `HEADER_SIZE + payload_len` bytes; UDP must not fragment it.

use thiserror::Error;

/// ASCII magic for the OynaStream transport revision.
pub const MAGIC: [u8; 4] = *b"OYN2";

/// Fixed header length. The `header_len` field is present so a future revision
/// can extend the header without reinterpreting old packets.
pub const HEADER_SIZE: usize = 44;

/// Extended header length carrying a 32-bit send timestamp (Phase 2 D7).
pub const EXTENDED_HEADER_SIZE: usize = 48;

/// A conservative datagram budget that stays below a 1500-byte path MTU after
/// IPv4 and UDP headers.
pub const MAX_DATAGRAM_SIZE: usize = 1200;

/// Maximum video payload carried by one datagram.
pub const MAX_PAYLOAD_SIZE: usize = MAX_DATAGRAM_SIZE - HEADER_SIZE;

/// Upper bound for one encoded access unit. A 4K HEVC keyframe is well below
/// this; the limit exists to reject corrupt or hostile length fields.
pub const MAX_FRAME_SIZE: usize = 64 * 1024 * 1024;

/// Packet type in the OYN2 header.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketType {
    /// A media fragment.
    Video = 1,
    /// A Reed-Solomon parity shard for a media group.
    Parity = 2,
    /// Session setup.
    Hello = 3,
    /// Session setup response.
    HelloAck = 4,
    /// Negative acknowledgement for missing media fragments.
    Nack = 5,
    /// Receiver report.
    Feedback = 6,
    /// Long-term-reference acknowledgement.
    LtrAck = 7,
    /// Round-trip probe.
    Ping = 8,
    /// Round-trip probe response.
    Pong = 9,
    /// One or more encoded audio frames (see [`crate::audio`]). Only sent to
    /// clients that negotiated Opus audio; never part of a video frame.
    Audio = 10,
    /// Viewer input with redundancy (plan 10). Only after the host advertises
    /// `udpInput`; sealed like every other datagram.
    Input = 12,
    /// Host acknowledgement of the highest contiguous input sequence.
    InputAck = 13,
    /// Host cursor shape id, position and visibility (plan 10). Latest wins.
    Cursor = 14,
    /// How the picture moved for the next frame (plan 12 R1). Latest wins.
    MotionHint = 15,
    /// Host to viewer: rumble for one pad (Phase 3 plan 03). Latest wins; the
    /// body is `pad u8, low u16, high u16, ttl_ms u16`.
    Rumble = 16,
}

impl TryFrom<u8> for PacketType {
    type Error = PacketError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Video),
            2 => Ok(Self::Parity),
            3 => Ok(Self::Hello),
            4 => Ok(Self::HelloAck),
            5 => Ok(Self::Nack),
            6 => Ok(Self::Feedback),
            7 => Ok(Self::LtrAck),
            8 => Ok(Self::Ping),
            9 => Ok(Self::Pong),
            10 => Ok(Self::Audio),
            12 => Ok(Self::Input),
            13 => Ok(Self::InputAck),
            14 => Ok(Self::Cursor),
            15 => Ok(Self::MotionHint),
            16 => Ok(Self::Rumble),
            other => Err(PacketError::UnknownType(other)),
        }
    }
}

impl PacketType {
    /// Returns true for packets that carry an access-unit fragment or parity.
    #[must_use]
    pub const fn is_media(self) -> bool {
        matches!(self, Self::Video | Self::Parity)
    }
}

/// Flag bits shared by video and parity packets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketFlags;

impl PacketFlags {
    /// This access unit is a keyframe and can start a decoder.
    pub const KEYFRAME: u8 = 0x01;
    /// This is the final media fragment of the frame.
    pub const LAST_FRAGMENT: u8 = 0x02;
    /// This packet is a retransmission.
    pub const RETRANSMIT: u8 = 0x04;
    /// This packet is a Reed-Solomon parity shard.
    pub const FEC_PARITY: u8 = 0x08;
    /// This packet carries an extended departure timestamp (Phase 2 D7).
    pub const SEND_TIME: u8 = 0x20;
    /// This packet carries the input sequence the host had applied when the
    /// frame was captured (Phase 3 plan 14 M7). Game mode only.
    pub const INPUT_SEQ: u8 = 0x40;
}

/// The fixed OYN2 header.
///
/// `frame_size` is the exact encoded access-unit length. It is repeated in
/// every packet so the receiver can trim zero padding after FEC recovery.
/// `fec_data_count` and `fec_parity_count` describe the group even when the
/// packet that would have defined its tail was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub packet_type: PacketType,
    pub flags: u8,
    pub session_id: u32,
    pub sequence: u32,
    pub frame_id: u32,
    pub pts_us: u32,
    pub frame_size: u32,
    pub fragment_index: u16,
    pub fragment_count: u16,
    pub fec_group_id: u16,
    pub fec_index: u8,
    pub fec_data_count: u8,
    pub fec_parity_count: u8,
    pub payload_len: u16,
    /// Non-cryptographic FNV-1a checksum over the complete access unit.
    pub frame_checksum: u32,
    /// Departure timestamp in microseconds for delay-gradient congestion control (Phase 2 D7).
    pub send_time_us: Option<u32>,
    /// The highest input sequence the host had applied when this frame was
    /// captured (Phase 3 plan 14 M7).
    ///
    /// The viewer knows when it sent that input, so the difference is the whole
    /// input-to-photon path — injection, the game's own render, capture, encode,
    /// network, decode and present — measured without a camera. The game's
    /// render time is included only for the part between injection and capture,
    /// which is why the label says so.
    pub input_seq: Option<u32>,
}

/// Computes the OYN2 frame checksum used to reject corrupt FEC assemblies.
///
/// This is FNV-1a, not a cryptographic hash. It is deliberately cheap enough
/// to run over every 1440p120 access unit and catches the packet-loss/FEC
/// corruption that WebCodecs otherwise reports as a fatal decoder error.
#[must_use]
pub fn frame_checksum(data: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5_u32;
    for byte in data {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

impl PacketHeader {
    /// Returns true when the keyframe flag is set.
    #[must_use]
    pub const fn is_keyframe(self) -> bool {
        self.flags & PacketFlags::KEYFRAME != 0
    }

    /// Returns true for the final media fragment of a frame.
    #[must_use]
    pub const fn is_last_fragment(self) -> bool {
        self.flags & PacketFlags::LAST_FRAGMENT != 0
    }

    /// Returns true for a retransmitted packet.
    #[must_use]
    pub const fn is_retransmit(self) -> bool {
        self.flags & PacketFlags::RETRANSMIT != 0
    }

    /// Returns true for a parity packet.
    #[must_use]
    pub fn is_parity(self) -> bool {
        self.packet_type == PacketType::Parity
    }

    /// Returns the wire length of this header.
    ///
    /// The optional fields are appended in a fixed order — send time, then input
    /// sequence — and the flags say which are present. `header_len` is the total,
    /// so a reader that does not know a field exists still skips it correctly.
    #[must_use]
    pub const fn wire_len(&self) -> usize {
        HEADER_SIZE
            + if self.send_time_us.is_some() { 4 } else { 0 }
            + if self.input_seq.is_some() { 4 } else { 0 }
    }

    /// Serializes the header into `out`.
    ///
    /// Writes [`Self::wire_len`] bytes: 44, plus 4 for the departure timestamp,
    /// plus 4 for the input sequence.
    ///
    /// # Errors
    ///
    /// Returns [`PacketError::TooShort`] when `out` cannot hold the header.
    pub fn write_into(&self, out: &mut [u8]) -> Result<(), PacketError> {
        let out_len = out.len();
        let header_len = self.wire_len();

        let mut flags = self.flags;
        if self.send_time_us.is_some() {
            flags |= PacketFlags::SEND_TIME;
        }
        if self.input_seq.is_some() {
            flags |= PacketFlags::INPUT_SEQ;
        }

        {
            // A fixed-size array, so every index below is provably in range.
            let header: &mut [u8; HEADER_SIZE] = out
                .get_mut(..HEADER_SIZE)
                .and_then(|slice| slice.try_into().ok())
                .ok_or(PacketError::TooShort(out_len))?;
            header[0..4].copy_from_slice(&MAGIC);
            header[4] = self.packet_type as u8;
            header[5] = flags;
            header[6..8]
                .copy_from_slice(&u16::try_from(header_len).unwrap_or(u16::MAX).to_be_bytes());
            header[8..12].copy_from_slice(&self.session_id.to_be_bytes());
            header[12..16].copy_from_slice(&self.sequence.to_be_bytes());
            header[16..20].copy_from_slice(&self.frame_id.to_be_bytes());
            header[20..24].copy_from_slice(&self.pts_us.to_be_bytes());
            header[24..28].copy_from_slice(&self.frame_size.to_be_bytes());
            header[28..30].copy_from_slice(&self.fragment_index.to_be_bytes());
            header[30..32].copy_from_slice(&self.fragment_count.to_be_bytes());
            header[32..34].copy_from_slice(&self.fec_group_id.to_be_bytes());
            header[34] = self.fec_index;
            header[35] = self.fec_data_count;
            header[36] = self.fec_parity_count;
            header[37] = 0; // reserved / alignment
            header[38..40].copy_from_slice(&self.payload_len.to_be_bytes());
            header[40..44].copy_from_slice(&self.frame_checksum.to_be_bytes());
        }

        let mut offset = HEADER_SIZE;
        for value in [self.send_time_us, self.input_seq].into_iter().flatten() {
            let field = out
                .get_mut(offset..offset + 4)
                .ok_or(PacketError::TooShort(out_len))?;
            field.copy_from_slice(&value.to_be_bytes());
            offset += 4;
        }
        Ok(())
    }

    /// Serializes this header and its payload into a new datagram.
    ///
    /// # Errors
    ///
    /// Returns an error when the payload length does not match the header or
    /// cannot fit in the 16-bit wire field.
    pub fn encode(&self, payload: &[u8]) -> Result<Vec<u8>, PacketError> {
        let payload_len = u16::try_from(payload.len())
            .map_err(|_| PacketError::PayloadTooLarge(payload.len()))?;
        if payload_len != self.payload_len {
            return Err(PacketError::PayloadLengthMismatch {
                header: self.payload_len,
                actual: payload_len,
            });
        }

        let header_len = self.wire_len();
        let mut out = vec![0u8; header_len + payload.len()];
        self.write_into(&mut out)?;
        if let Some(dst) = out.get_mut(header_len..) {
            dst.copy_from_slice(payload);
        }
        Ok(out)
    }

    /// Parses a datagram and returns its header plus the payload slice.
    ///
    /// Extra trailing bytes beyond `header_len + payload_len` are ignored so a
    /// future extension can append fields without changing this parser.
    ///
    /// # Errors
    ///
    /// Returns an error for a short datagram, bad magic, unknown type, invalid
    /// header length, malformed media metadata, or a truncated payload.
    pub fn parse(datagram: &[u8]) -> Result<(Self, &[u8]), PacketError> {
        let prefix: &[u8; 8] = datagram
            .get(..8)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(PacketError::TooShort(datagram.len()))?;
        if prefix.first_chunk::<4>() != Some(&MAGIC) {
            return Err(PacketError::InvalidMagic);
        }

        let packet_type = PacketType::try_from(prefix[4])?;
        let flags = prefix[5];
        let header_len = u16::from_be_bytes([prefix[6], prefix[7]]);
        if usize::from(header_len) < HEADER_SIZE {
            return Err(PacketError::InvalidHeaderLength(header_len));
        }
        if datagram.len() < usize::from(header_len) {
            return Err(PacketError::Truncated {
                declared: usize::from(header_len),
                actual: datagram.len(),
            });
        }

        let header: &[u8; HEADER_SIZE] = datagram
            .get(..HEADER_SIZE)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(PacketError::Truncated {
                declared: usize::from(header_len),
                actual: datagram.len(),
            })?;

        let session_id = u32::from_be_bytes(header[8..12].try_into().unwrap_or_default());
        let sequence = u32::from_be_bytes(header[12..16].try_into().unwrap_or_default());
        let frame_id = u32::from_be_bytes(header[16..20].try_into().unwrap_or_default());
        let pts_us = u32::from_be_bytes(header[20..24].try_into().unwrap_or_default());
        let frame_size = u32::from_be_bytes(header[24..28].try_into().unwrap_or_default());
        let fragment_index = u16::from_be_bytes(header[28..30].try_into().unwrap_or_default());
        let fragment_count = u16::from_be_bytes(header[30..32].try_into().unwrap_or_default());
        let fec_group_id = u16::from_be_bytes(header[32..34].try_into().unwrap_or_default());
        let fec_index = header[34];
        let fec_data_count = header[35];
        let fec_parity_count = header[36];
        let payload_len = u16::from_be_bytes(header[38..40].try_into().unwrap_or_default());
        let frame_checksum = u32::from_be_bytes(header[40..44].try_into().unwrap_or_default());

        let total = usize::from(header_len)
            .checked_add(usize::from(payload_len))
            .ok_or(PacketError::InvalidField("length overflow"))?;
        if datagram.len() < total {
            return Err(PacketError::Truncated {
                declared: total,
                actual: datagram.len(),
            });
        }

        // The flags say which optional fields are present, and `header_len` must
        // cover them. Reading the length instead would make a header that
        // carries only the input sequence indistinguishable from one that
        // carries only the send time.
        let mut optional_len = HEADER_SIZE;
        if flags & PacketFlags::SEND_TIME != 0 {
            optional_len += 4;
        }
        if flags & PacketFlags::INPUT_SEQ != 0 {
            optional_len += 4;
        }
        if usize::from(header_len) < optional_len {
            return Err(PacketError::InvalidHeaderLength(header_len));
        }

        let mut offset = HEADER_SIZE;
        let mut read_optional = || -> Option<u32> {
            let value = datagram
                .get(offset..offset + 4)
                .and_then(|slice| slice.try_into().ok())
                .map(u32::from_be_bytes);
            offset += 4;
            value
        };
        let send_time_us = if flags & PacketFlags::SEND_TIME != 0 {
            read_optional()
        } else {
            None
        };
        let input_seq = if flags & PacketFlags::INPUT_SEQ != 0 {
            read_optional()
        } else {
            None
        };

        let header = Self {
            packet_type,
            flags,
            session_id,
            sequence,
            frame_id,
            pts_us,
            frame_size,
            fragment_index,
            fragment_count,
            fec_group_id,
            fec_index,
            fec_data_count,
            fec_parity_count,
            payload_len,
            frame_checksum,
            send_time_us,
            input_seq,
        };
        header.validate_media()?;

        let payload =
            datagram
                .get(usize::from(header_len)..total)
                .ok_or(PacketError::Truncated {
                    declared: total,
                    actual: datagram.len(),
                })?;
        Ok((header, payload))
    }

    fn validate_media(&self) -> Result<(), PacketError> {
        if !self.packet_type.is_media() {
            return Ok(());
        }

        if self.frame_size == 0 {
            return Err(PacketError::InvalidField("frame_size is zero"));
        }
        if usize::try_from(self.frame_size)
            .map_err(|_| PacketError::InvalidField("frame_size is not addressable"))?
            > MAX_FRAME_SIZE
        {
            return Err(PacketError::InvalidField("frame_size exceeds limit"));
        }
        if self.fragment_count == 0 {
            return Err(PacketError::InvalidField("fragment_count is zero"));
        }
        if self.fragment_index >= self.fragment_count {
            return Err(PacketError::InvalidField(
                "fragment_index is outside fragment_count",
            ));
        }
        if self.fec_data_count == 0 {
            return Err(PacketError::InvalidField("fec_data_count is zero"));
        }
        let total_shards = u16::from(self.fec_data_count) + u16::from(self.fec_parity_count);
        if total_shards > 255 {
            return Err(PacketError::InvalidField(
                "fec_data_count + fec_parity_count exceeds 255",
            ));
        }
        if u16::from(self.fec_index) >= total_shards {
            return Err(PacketError::InvalidField(
                "fec_index is outside the FEC group",
            ));
        }
        if self.payload_len == 0 {
            return Err(PacketError::InvalidField("payload_len is zero"));
        }

        match self.packet_type {
            PacketType::Video if u16::from(self.fec_index) >= u16::from(self.fec_data_count) => {
                Err(PacketError::InvalidField("data packet has a parity index"))
            }
            PacketType::Parity if self.fec_parity_count == 0 => Err(PacketError::InvalidField(
                "parity packet has no parity shards",
            )),
            PacketType::Parity if u16::from(self.fec_index) < u16::from(self.fec_data_count) => {
                Err(PacketError::InvalidField("parity packet has a data index"))
            }
            _ => Ok(()),
        }
    }
}

/// Framing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PacketError {
    #[error("datagram is too short: {0} bytes")]
    TooShort(usize),
    #[error("invalid OYN2 magic")]
    InvalidMagic,
    #[error("unknown packet type {0}")]
    UnknownType(u8),
    #[error("invalid header length {0}")]
    InvalidHeaderLength(u16),
    #[error("declared length {declared} exceeds datagram length {actual}")]
    Truncated { declared: usize, actual: usize },
    #[error("payload too large: {0} bytes")]
    PayloadTooLarge(usize),
    #[error("header payload length {header} does not match actual {actual}")]
    PayloadLengthMismatch { header: u16, actual: u16 },
    #[error("invalid field: {0}")]
    InvalidField(&'static str),
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;

    fn header() -> PacketHeader {
        PacketHeader {
            packet_type: PacketType::Video,
            flags: PacketFlags::KEYFRAME,
            session_id: 0x0102_0304,
            sequence: 77,
            frame_id: 9,
            pts_us: 123_456,
            frame_size: 4_000_000,
            fragment_index: 3,
            fragment_count: 900,
            fec_group_id: 12,
            fec_index: 3,
            fec_data_count: 10,
            fec_parity_count: 2,
            payload_len: 1150,
            frame_checksum: 0xdead_beef,
            send_time_us: None,
            input_seq: None,
        }
    }

    #[test]
    fn roundtrip_with_send_time_preserves_extended_header() {
        let mut header = header();
        header.flags |= PacketFlags::SEND_TIME;
        header.send_time_us = Some(987_654_321);
        let payload = vec![0xB2; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert_eq!(datagram.len(), EXTENDED_HEADER_SIZE + payload.len());

        let (parsed, parsed_payload) = PacketHeader::parse(&datagram).unwrap();
        assert_eq!(parsed, header);
        assert_eq!(parsed.send_time_us, Some(987_654_321));
        assert!(parsed.flags & PacketFlags::SEND_TIME != 0);
        assert_eq!(parsed_payload, payload);
    }

    #[test]
    fn roundtrip_with_input_seq_preserves_the_tag() {
        let mut header = header();
        header.input_seq = Some(0x0000_2a01);
        let payload = vec![0xB2; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert_eq!(datagram.len(), HEADER_SIZE + 4 + payload.len());
        assert!(datagram[5] & PacketFlags::INPUT_SEQ != 0);
        assert_eq!(datagram[5] & PacketFlags::SEND_TIME, 0);
        // The tag sits directly after the fixed header when there is no send
        // time, so a reader that only knows the flags still finds it.
        assert_eq!(
            &datagram[HEADER_SIZE..HEADER_SIZE + 4],
            &[0x00, 0x00, 0x2a, 0x01]
        );

        let (parsed, parsed_payload) = PacketHeader::parse(&datagram).unwrap();
        // `write_into` derives the flag from the field, so the in-memory
        // `flags` is not the thing to compare; every other field is.
        assert_eq!(parsed.flags, header.flags | PacketFlags::INPUT_SEQ);
        assert_eq!(parsed.input_seq, Some(0x0000_2a01));
        assert_eq!(parsed.send_time_us, None);
        assert_eq!(parsed.frame_id, header.frame_id);
        assert_eq!(parsed.frame_checksum, header.frame_checksum);
        assert_eq!(parsed_payload, payload);
    }

    #[test]
    fn roundtrip_with_both_optional_fields_keeps_them_apart() {
        let mut header = header();
        header.send_time_us = Some(0x1111_2222);
        header.input_seq = Some(0x3333_4444);
        let payload = vec![0xB2; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert_eq!(datagram.len(), HEADER_SIZE + 8 + payload.len());
        assert_eq!(&datagram[44..48], &[0x11, 0x11, 0x22, 0x22]);
        assert_eq!(&datagram[48..52], &[0x33, 0x33, 0x44, 0x44]);

        let (parsed, _) = PacketHeader::parse(&datagram).unwrap();
        assert_eq!(parsed.send_time_us, Some(0x1111_2222));
        assert_eq!(parsed.input_seq, Some(0x3333_4444));
    }

    #[test]
    fn a_tagged_header_that_is_too_short_is_rejected() {
        let mut header = header();
        header.input_seq = Some(7);
        let payload = vec![0xB2; usize::from(header.payload_len)];
        let mut datagram = header.encode(&payload).unwrap();
        // Claim the base length while the flag still promises a tag.
        datagram[6..8].copy_from_slice(&u16::try_from(HEADER_SIZE).unwrap().to_be_bytes());
        assert_eq!(
            PacketHeader::parse(&datagram),
            Err(PacketError::InvalidHeaderLength(
                u16::try_from(HEADER_SIZE).unwrap()
            ))
        );
    }

    #[test]
    fn an_untagged_header_is_still_forty_four_bytes() {
        let header = header();
        let payload = vec![0xB2; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert_eq!(datagram.len(), HEADER_SIZE + payload.len());
        assert_eq!(datagram[5] & PacketFlags::INPUT_SEQ, 0);
        let (parsed, _) = PacketHeader::parse(&datagram).unwrap();
        assert_eq!(parsed.input_seq, None);
    }

    #[test]
    fn roundtrip_preserves_every_field() {
        let header = header();
        let payload = vec![0xA5; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert_eq!(datagram.len(), HEADER_SIZE + payload.len());

        let (parsed, parsed_payload) = PacketHeader::parse(&datagram).unwrap();
        assert_eq!(parsed, header);
        assert_eq!(parsed_payload, payload);
    }

    #[test]
    fn missing_final_data_packet_still_describes_k_and_m() {
        let mut header = header();
        header.packet_type = PacketType::Parity;
        header.fec_index = 10;
        header.payload_len = 800;
        let payload = vec![0x11; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();

        let (parsed, _) = PacketHeader::parse(&datagram).unwrap();
        assert_eq!(parsed.fec_data_count, 10);
        assert_eq!(parsed.fec_parity_count, 2);
        assert_eq!(parsed.fec_index, 10);
        assert!(parsed.is_parity());
    }

    #[test]
    fn rejects_short_and_bad_magic() {
        assert!(matches!(
            PacketHeader::parse(&[0u8; 7]),
            Err(PacketError::TooShort(7))
        ));

        let payload = vec![0u8; usize::from(header().payload_len)];
        let mut datagram = header().encode(&payload).unwrap();
        datagram[0] = b'X';
        assert!(matches!(
            PacketHeader::parse(&datagram),
            Err(PacketError::InvalidMagic)
        ));
    }

    #[test]
    fn rejects_data_packet_with_parity_index() {
        let mut header = header();
        header.fec_index = 10;
        let payload = vec![0u8; usize::from(header.payload_len)];
        let datagram = header.encode(&payload).unwrap();
        assert!(matches!(
            PacketHeader::parse(&datagram),
            Err(PacketError::InvalidField("data packet has a parity index"))
        ));
    }

    #[test]
    fn rejects_mismatched_payload_length() {
        let header = header();
        assert!(matches!(
            header.encode(&[0u8; 10]),
            Err(PacketError::PayloadLengthMismatch { .. })
        ));
    }
}
