//! OPV1 TCP framing: the 16-byte header and one frame at a time.
//!
//! This module is deliberately I/O-free. Hosts and viewers keep their async
//! socket loops and call [`decode_header`] before allocating, then
//! [`decode_packet`] for a borrowed frame. The byte-exact specification is
//! `docs/design/opv1-wire.md`; OPV2 UDP framing lives in [`crate::packet`].
//!
//! Unknown packet types are forwarded as [`PacketType::Unknown`] so a receiver
//! can ignore a future extension without closing the connection. Only
//! [`PacketType::try_from`] rejects them.

use thiserror::Error;

/// ASCII magic at the start of every OYN1 frame.
pub const MAGIC: [u8; 4] = *b"OYN1";
/// Fixed header size before the payload.
pub const HEADER_SIZE: usize = 16;
/// Largest payload a frame may declare: 16 MiB.
pub const MAX_OYN1_PAYLOAD: usize = 16 * 1024 * 1024;
pub const MAX_OPV1_PAYLOAD: usize = MAX_OYN1_PAYLOAD;

/// OPV1 packet type.
///
/// [`PacketType::Unknown`] carries any unassigned wire value. Framing tolerates
/// it; application dispatch ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketType {
    Hello,
    HelloAck,
    Video,
    Mouse,
    Key,
    Control,
    Ping,
    Pong,
    Nack,
    Feedback,
    Timing,
    Capabilities,
    Audio,
    Clipboard,
    Notice,
    Gamepad,
    /// An unassigned type. Framing forwards it unchanged.
    Unknown(u8),
}

impl PacketType {
    /// Map a wire byte to a packet type without rejecting unknown values.
    #[must_use]
    pub const fn from_wire(value: u8) -> Self {
        match value {
            1 => Self::Hello,
            2 => Self::HelloAck,
            3 => Self::Video,
            4 => Self::Mouse,
            5 => Self::Key,
            6 => Self::Control,
            7 => Self::Ping,
            8 => Self::Pong,
            9 => Self::Nack,
            10 => Self::Feedback,
            11 => Self::Timing,
            12 => Self::Capabilities,
            13 => Self::Audio,
            14 => Self::Clipboard,
            15 => Self::Notice,
            16 => Self::Gamepad,
            other => Self::Unknown(other),
        }
    }

    /// The wire byte for this type.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        match self {
            Self::Hello => 1,
            Self::HelloAck => 2,
            Self::Video => 3,
            Self::Mouse => 4,
            Self::Key => 5,
            Self::Control => 6,
            Self::Ping => 7,
            Self::Pong => 8,
            Self::Nack => 9,
            Self::Feedback => 10,
            Self::Timing => 11,
            Self::Capabilities => 12,
            Self::Audio => 13,
            Self::Clipboard => 14,
            Self::Notice => 15,
            Self::Gamepad => 16,
            Self::Unknown(value) => value,
        }
    }

    /// Lower-case name used by logs and the conformance vectors.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::HelloAck => "helloAck",
            Self::Video => "video",
            Self::Mouse => "mouse",
            Self::Key => "key",
            Self::Control => "control",
            Self::Ping => "ping",
            Self::Pong => "pong",
            Self::Nack => "nack",
            Self::Feedback => "feedback",
            Self::Timing => "timing",
            Self::Capabilities => "capabilities",
            Self::Audio => "audio",
            Self::Clipboard => "clipboard",
            Self::Notice => "notice",
            Self::Gamepad => "gamepad",
            Self::Unknown(_) => "unknown",
        }
    }
}

impl TryFrom<u8> for PacketType {
    type Error = Opv1Error;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match Self::from_wire(value) {
            Self::Unknown(unknown) => Err(Opv1Error::UnknownType(unknown)),
            known => Ok(known),
        }
    }
}

impl From<PacketType> for u8 {
    fn from(kind: PacketType) -> Self {
        kind.wire_id()
    }
}

/// Decoded OPV1 header.
///
/// `payload_len` is the declared length from the wire; use
/// [`PacketHeader::payload_len_usize`] after [`decode_header`], which has
/// already enforced [`MAX_OPV1_PAYLOAD`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    pub kind: PacketType,
    pub flags: u8,
    /// Senders write zero; receivers ignore non-zero values.
    pub reserved: u16,
    /// Advisory per-sender counter; receivers ignore it.
    pub sequence: u32,
    pub payload_len: u32,
}

impl PacketHeader {
    #[must_use]
    pub const fn new(
        kind: PacketType,
        flags: u8,
        reserved: u16,
        sequence: u32,
        payload_len: u32,
    ) -> Self {
        Self {
            kind,
            flags,
            reserved,
            sequence,
            payload_len,
        }
    }

    /// Convert the declared length to `usize`, rejecting values above the
    /// maximum. [`decode_header`] only returns headers that already pass.
    pub fn payload_len_usize(self) -> Result<usize, Opv1Error> {
        let length = usize::try_from(self.payload_len)
            .map_err(|_| Opv1Error::LengthExceedsMax(usize::MAX))?;
        if length > MAX_OPV1_PAYLOAD {
            return Err(Opv1Error::LengthExceedsMax(length));
        }
        Ok(length)
    }
}

/// One decoded frame that borrows its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    pub header: PacketHeader,
    pub payload: &'a [u8],
    /// Bytes occupied by this frame, including the header. The caller advances
    /// by this amount; trailing bytes are not part of the payload.
    pub consumed: usize,
}

/// Decode a 16-byte OPV1 header.
///
/// Unknown packet types are accepted. A declared payload above
/// [`MAX_OPV1_PAYLOAD`] is rejected here, before any caller allocates.
///
/// # Errors
///
/// `bad_magic`, `truncated`, or `length_exceeds_max`.
pub fn decode_header(bytes: &[u8]) -> Result<PacketHeader, Opv1Error> {
    if bytes.len() < HEADER_SIZE {
        return Err(Opv1Error::Truncated {
            needed: HEADER_SIZE,
            actual: bytes.len(),
        });
    }
    let magic = bytes.get(0..MAGIC.len()).ok_or(Opv1Error::Truncated {
        needed: MAGIC.len(),
        actual: bytes.len(),
    })?;
    if magic != MAGIC {
        return Err(Opv1Error::BadMagic);
    }
    let kind = PacketType::from_wire(byte_at(bytes, 4)?);
    let flags = byte_at(bytes, 5)?;
    let reserved = be_u16(bytes, 6)?;
    let sequence = be_u32(bytes, 8)?;
    let payload_len = be_u32(bytes, 12)?;
    let header = PacketHeader::new(kind, flags, reserved, sequence, payload_len);
    // Validate the length here so no adapter can allocate an oversized frame.
    header.payload_len_usize()?;
    Ok(header)
}

/// Decode one frame, ignoring bytes after it.
///
/// The returned [`Packet::consumed`] is `16 + payload_len`. A stream reader
/// must read exactly that many bytes; a buffer reader advances by it.
///
/// # Errors
///
/// The header errors from [`decode_header`], or `truncated` when the buffer
/// holds fewer than the declared payload bytes.
pub fn decode_packet(bytes: &[u8]) -> Result<Packet<'_>, Opv1Error> {
    let header = decode_header(bytes)?;
    let payload_len = header.payload_len_usize()?;
    let total = HEADER_SIZE
        .checked_add(payload_len)
        .ok_or(Opv1Error::LengthExceedsMax(payload_len))?;
    if bytes.len() < total {
        return Err(Opv1Error::Truncated {
            needed: total,
            actual: bytes.len(),
        });
    }
    let payload = bytes.get(HEADER_SIZE..total).ok_or(Opv1Error::Truncated {
        needed: total,
        actual: bytes.len(),
    })?;
    Ok(Packet {
        header,
        payload,
        consumed: total,
    })
}

/// Decode one frame and reject any bytes after it.
///
/// # Errors
///
/// The errors from [`decode_packet`], plus `payload_length_mismatch` when the
/// buffer is longer than the declared frame.
pub fn decode_packet_exact(bytes: &[u8]) -> Result<Packet<'_>, Opv1Error> {
    let packet = decode_packet(bytes)?;
    if packet.consumed != bytes.len() {
        return Err(Opv1Error::PayloadLengthMismatch {
            expected: packet.consumed,
            actual: bytes.len(),
        });
    }
    Ok(packet)
}

/// Encode one frame with a zero reserved field and zero sequence.
///
/// Hosts and viewers that do not use the advisory sequence call this.
///
/// # Errors
///
/// `length_exceeds_max` when the payload does not fit the wire limit.
pub fn encode_packet(kind: PacketType, flags: u8, payload: &[u8]) -> Result<Vec<u8>, Opv1Error> {
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| Opv1Error::LengthExceedsMax(payload.len()))?;
    let header = PacketHeader::new(kind, flags, 0, 0, payload_len);
    encode_packet_with_header(header, payload)
}

/// Encode one frame with full header control.
///
/// `header.payload_len` must equal `payload.len()` so a caller cannot write a
/// header that disagrees with the bytes that follow.
///
/// # Errors
///
/// `payload_length_mismatch`, `length_exceeds_max`, or `buffer_too_small`.
pub fn encode_packet_with_header(
    header: PacketHeader,
    payload: &[u8],
) -> Result<Vec<u8>, Opv1Error> {
    let declared =
        usize::try_from(header.payload_len).map_err(|_| Opv1Error::LengthExceedsMax(usize::MAX))?;
    if declared != payload.len() {
        return Err(Opv1Error::PayloadLengthMismatch {
            expected: declared,
            actual: payload.len(),
        });
    }
    if payload.len() > MAX_OPV1_PAYLOAD {
        return Err(Opv1Error::LengthExceedsMax(payload.len()));
    }
    let total = HEADER_SIZE
        .checked_add(payload.len())
        .ok_or(Opv1Error::LengthExceedsMax(payload.len()))?;
    let mut out = vec![0u8; total];
    let written = encode_into(&mut out, header, payload)?;
    if written != total {
        return Err(Opv1Error::BufferTooSmall {
            needed: total,
            available: written,
        });
    }
    Ok(out)
}

/// Encode one frame into a caller-provided buffer.
///
/// Returns the number of bytes written. The buffer must hold
/// `HEADER_SIZE + payload.len()` bytes; the rest is untouched.
///
/// # Errors
///
/// `payload_length_mismatch`, `length_exceeds_max`, or `buffer_too_small`.
pub fn encode_into(
    destination: &mut [u8],
    header: PacketHeader,
    payload: &[u8],
) -> Result<usize, Opv1Error> {
    let declared =
        usize::try_from(header.payload_len).map_err(|_| Opv1Error::LengthExceedsMax(usize::MAX))?;
    if declared != payload.len() {
        return Err(Opv1Error::PayloadLengthMismatch {
            expected: declared,
            actual: payload.len(),
        });
    }
    if payload.len() > MAX_OPV1_PAYLOAD {
        return Err(Opv1Error::LengthExceedsMax(payload.len()));
    }
    let total = HEADER_SIZE
        .checked_add(payload.len())
        .ok_or(Opv1Error::LengthExceedsMax(payload.len()))?;
    let available = destination.len();
    if available < total {
        return Err(Opv1Error::BufferTooSmall {
            needed: total,
            available,
        });
    }

    let payload_len =
        u32::try_from(payload.len()).map_err(|_| Opv1Error::LengthExceedsMax(payload.len()))?;
    let magic = destination
        .get_mut(0..MAGIC.len())
        .ok_or(Opv1Error::BufferTooSmall {
            needed: total,
            available,
        })?;
    magic.copy_from_slice(&MAGIC);
    let kind = destination.get_mut(4).ok_or(Opv1Error::BufferTooSmall {
        needed: total,
        available,
    })?;
    *kind = header.kind.wire_id();
    let flags = destination.get_mut(5).ok_or(Opv1Error::BufferTooSmall {
        needed: total,
        available,
    })?;
    *flags = header.flags;
    let reserved = destination.get_mut(6..8).ok_or(Opv1Error::BufferTooSmall {
        needed: total,
        available,
    })?;
    reserved.copy_from_slice(&header.reserved.to_be_bytes());
    let sequence = destination
        .get_mut(8..12)
        .ok_or(Opv1Error::BufferTooSmall {
            needed: total,
            available,
        })?;
    sequence.copy_from_slice(&header.sequence.to_be_bytes());
    let length = destination
        .get_mut(12..16)
        .ok_or(Opv1Error::BufferTooSmall {
            needed: total,
            available,
        })?;
    length.copy_from_slice(&payload_len.to_be_bytes());
    let body = destination
        .get_mut(HEADER_SIZE..total)
        .ok_or(Opv1Error::BufferTooSmall {
            needed: total,
            available,
        })?;
    body.copy_from_slice(payload);
    Ok(total)
}

fn byte_at(bytes: &[u8], offset: usize) -> Result<u8, Opv1Error> {
    bytes.get(offset).copied().ok_or(Opv1Error::Truncated {
        needed: offset.saturating_add(1),
        actual: bytes.len(),
    })
}

fn be_u16(bytes: &[u8], offset: usize) -> Result<u16, Opv1Error> {
    let end = offset.saturating_add(2);
    let slice = bytes.get(offset..end).ok_or(Opv1Error::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    let value: [u8; 2] = slice.try_into().map_err(|_| Opv1Error::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    Ok(u16::from_be_bytes(value))
}

fn be_u32(bytes: &[u8], offset: usize) -> Result<u32, Opv1Error> {
    let end = offset.saturating_add(4);
    let slice = bytes.get(offset..end).ok_or(Opv1Error::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    let value: [u8; 4] = slice.try_into().map_err(|_| Opv1Error::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    Ok(u32::from_be_bytes(value))
}

/// Framing errors. The `code` strings are stable and shared with the
/// conformance vectors and the Swift/Kotlin ports.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum Opv1Error {
    #[error("invalid OPV1 magic")]
    BadMagic,
    #[error("truncated OPV1 frame: needed {needed} bytes, got {actual}")]
    Truncated { needed: usize, actual: usize },
    #[error("unknown OPV1 packet type {0}")]
    UnknownType(u8),
    #[error("OPV1 payload length {0} exceeds the {MAX_OPV1_PAYLOAD}-byte maximum")]
    LengthExceedsMax(usize),
    #[error("OPV1 payload length mismatch: expected {expected}, got {actual}")]
    PayloadLengthMismatch { expected: usize, actual: usize },
    #[error("OPV1 encode buffer too small: needed {needed} bytes, got {available}")]
    BufferTooSmall { needed: usize, available: usize },
}

impl Opv1Error {
    /// Stable lower-case code used by `tests/conformance/opv1-vectors.json`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::BadMagic => "bad_magic",
            Self::Truncated { .. } => "truncated",
            Self::UnknownType(_) => "unknown_type",
            Self::LengthExceedsMax(_) => "length_exceeds_max",
            Self::PayloadLengthMismatch { .. } => "payload_length_mismatch",
            Self::BufferTooSmall { .. } => "buffer_too_small",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header_bytes(kind: u8, flags: u8, reserved: u16, sequence: u32, length: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_SIZE);
        bytes.extend_from_slice(&MAGIC);
        bytes.push(kind);
        bytes.push(flags);
        bytes.extend_from_slice(&reserved.to_be_bytes());
        bytes.extend_from_slice(&sequence.to_be_bytes());
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes
    }

    #[test]
    fn header_roundtrips_all_fields() {
        let bytes = header_bytes(16, 0x5a, 0x1234, 0xdead_beef, 13);
        let header = decode_header(&bytes).expect("valid header");
        assert_eq!(header.kind, PacketType::Gamepad);
        assert_eq!(header.flags, 0x5a);
        assert_eq!(header.reserved, 0x1234);
        assert_eq!(header.sequence, 0xdead_beef);
        assert_eq!(header.payload_len, 13);

        let encoded = encode_packet_with_header(header, &[7; 13]).expect("encode");
        assert_eq!(
            encoded.get(..HEADER_SIZE).expect("header prefix"),
            bytes.as_slice()
        );
        assert_eq!(encoded.len(), HEADER_SIZE + 13);
    }

    #[test]
    fn every_known_type_maps_both_ways() {
        for id in 1..=16 {
            let kind = PacketType::from_wire(id);
            assert_ne!(kind, PacketType::Unknown(id));
            assert_eq!(kind.wire_id(), id);
            assert_eq!(u8::from(kind), id);
            assert_eq!(PacketType::try_from(id).expect("known"), kind);
        }
        assert_eq!(PacketType::from_wire(0), PacketType::Unknown(0));
        assert_eq!(PacketType::from_wire(17), PacketType::Unknown(17));
        assert_eq!(PacketType::from_wire(255), PacketType::Unknown(255));
    }

    #[test]
    fn unknown_type_is_forwarded_by_framing_but_rejected_by_strict_parsing() {
        let bytes = header_bytes(0xfe, 0, 0, 0, 3);
        let header = decode_header(&bytes).expect("framing accepts unknown");
        assert_eq!(header.kind, PacketType::Unknown(0xfe));
        assert_eq!(
            PacketType::try_from(0xfe),
            Err(Opv1Error::UnknownType(0xfe))
        );
    }

    #[test]
    fn non_zero_reserved_is_accepted_and_roundtrips() {
        let bytes = header_bytes(4, 0, 0xffff, 0, 12);
        let header = decode_header(&bytes).expect("reserved is ignored");
        assert_eq!(header.reserved, 0xffff);
        let packet = encode_packet_with_header(header, &[0; 12]).expect("encode");
        assert_eq!(packet.get(6..8), Some(&[0xff, 0xff][..]));
    }

    #[test]
    fn rejects_bad_magic_before_anything_else() {
        let mut bytes = header_bytes(1, 0, 0, 0, 0);
        if let Some(first) = bytes.first_mut() {
            *first = b'X';
        }
        assert_eq!(decode_header(&bytes), Err(Opv1Error::BadMagic));
    }

    #[test]
    fn rejects_short_headers() {
        assert_eq!(
            decode_header(&[]),
            Err(Opv1Error::Truncated {
                needed: HEADER_SIZE,
                actual: 0
            })
        );
        assert_eq!(
            decode_header(&[0; 15]),
            Err(Opv1Error::Truncated {
                needed: HEADER_SIZE,
                actual: 15
            })
        );
    }

    #[test]
    fn rejects_oversized_declared_length_before_payload_allocation() {
        let bytes = header_bytes(3, 0, 0, 0, 16 * 1024 * 1024 + 1);
        assert_eq!(
            decode_header(&bytes),
            Err(Opv1Error::LengthExceedsMax(16 * 1024 * 1024 + 1))
        );
        assert!(matches!(
            decode_packet(&bytes),
            Err(Opv1Error::LengthExceedsMax(_))
        ));
    }

    #[test]
    fn accepts_the_exact_maximum_length_but_requires_the_payload() {
        let bytes = header_bytes(3, 0, 0, 0, 16 * 1024 * 1024);
        let header = decode_header(&bytes).expect("the maximum itself is valid");
        assert_eq!(header.payload_len_usize().expect("fits"), 16_777_216);
        assert_eq!(
            decode_packet(&bytes),
            Err(Opv1Error::Truncated {
                needed: HEADER_SIZE + 16 * 1024 * 1024,
                actual: HEADER_SIZE
            })
        );
    }

    #[test]
    fn rejects_truncated_payload() {
        let mut bytes = header_bytes(3, 0, 0, 0, 4);
        bytes.extend_from_slice(&[1, 2]);
        assert_eq!(
            decode_packet(&bytes),
            Err(Opv1Error::Truncated {
                needed: HEADER_SIZE + 4,
                actual: HEADER_SIZE + 2
            })
        );
    }

    #[test]
    fn decode_packet_ignores_trailing_bytes_and_reports_consumed() {
        let mut bytes = header_bytes(7, 0, 0, 0, 8);
        bytes.extend_from_slice(&42u64.to_be_bytes());
        bytes.extend_from_slice(&[0xaa, 0xbb]);
        let packet = decode_packet(&bytes).expect("first frame");
        assert_eq!(packet.payload, &42u64.to_be_bytes());
        assert_eq!(packet.consumed, HEADER_SIZE + 8);
        assert_eq!(
            decode_packet_exact(&bytes),
            Err(Opv1Error::PayloadLengthMismatch {
                expected: HEADER_SIZE + 8,
                actual: HEADER_SIZE + 10
            })
        );
    }

    #[test]
    fn decodes_two_concatenated_frames() {
        let first = encode_packet(PacketType::Ping, 0, &7u64.to_be_bytes()).expect("ping");
        let second = encode_packet(PacketType::Pong, 0, &[9; 24]).expect("pong");
        let mut bytes = first;
        bytes.extend_from_slice(&second);

        let packet = decode_packet(&bytes).expect("first");
        assert_eq!(packet.header.kind, PacketType::Ping);
        assert_eq!(packet.consumed, HEADER_SIZE + 8);
        let rest = bytes.get(packet.consumed..).expect("rest");
        let next = decode_packet_exact(rest).expect("second");
        assert_eq!(next.header.kind, PacketType::Pong);
        assert_eq!(next.payload.len(), 24);
    }

    #[test]
    fn empty_payload_frames_are_valid() {
        let bytes = encode_packet(PacketType::Ping, 0, &[]).expect("empty ping");
        let packet = decode_packet_exact(&bytes).expect("empty ping is valid");
        assert_eq!(packet.payload.len(), 0);
        assert_eq!(packet.consumed, HEADER_SIZE);
    }

    #[test]
    fn sequence_wraps_and_is_preserved() {
        let header = PacketHeader::new(PacketType::Video, 0, 0, u32::MAX, 1);
        let bytes = encode_packet_with_header(header, &[0]).expect("encode");
        let packet = decode_packet_exact(&bytes).expect("decode");
        assert_eq!(packet.header.sequence, u32::MAX);
    }

    #[test]
    fn encode_rejects_header_length_mismatch() {
        let header = PacketHeader::new(PacketType::Video, 0, 0, 0, 9);
        assert_eq!(
            encode_packet_with_header(header, &[0; 4]),
            Err(Opv1Error::PayloadLengthMismatch {
                expected: 9,
                actual: 4
            })
        );
    }

    #[test]
    fn encode_into_reports_a_short_buffer() {
        let header = PacketHeader::new(PacketType::Ping, 0, 0, 0, 8);
        let mut out = [0u8; 20];
        assert_eq!(
            encode_into(&mut out, header, &[0; 8]),
            Err(Opv1Error::BufferTooSmall {
                needed: 24,
                available: 20
            })
        );
        assert_eq!(&out, &[0; 20], "a short buffer is left untouched");
    }

    #[test]
    fn encode_rejects_payloads_above_the_maximum() {
        let header = PacketHeader::new(PacketType::Video, 0, 0, 0, 16 * 1024 * 1024 + 1);
        let payload = vec![0u8; 16 * 1024 * 1024 + 1];
        assert_eq!(
            encode_packet_with_header(header, &payload),
            Err(Opv1Error::LengthExceedsMax(16 * 1024 * 1024 + 1))
        );
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(Opv1Error::BadMagic.code(), "bad_magic");
        assert_eq!(
            Opv1Error::Truncated {
                needed: 1,
                actual: 0
            }
            .code(),
            "truncated"
        );
        assert_eq!(Opv1Error::UnknownType(9).code(), "unknown_type");
        assert_eq!(Opv1Error::LengthExceedsMax(1).code(), "length_exceeds_max");
        assert_eq!(
            Opv1Error::PayloadLengthMismatch {
                expected: 1,
                actual: 2
            }
            .code(),
            "payload_length_mismatch"
        );
        assert_eq!(
            Opv1Error::BufferTooSmall {
                needed: 1,
                available: 0
            }
            .code(),
            "buffer_too_small"
        );
    }

    #[test]
    fn every_prefix_of_a_valid_frame_panics_free() {
        let bytes = encode_packet(PacketType::Video, 1, &[0x55; 12]).expect("encode");
        for length in 0..bytes.len() {
            let prefix = bytes.get(..length).expect("prefix");
            let result = decode_packet(prefix);
            assert!(result.is_err(), "prefix {length} must be truncated");
        }
    }
}
