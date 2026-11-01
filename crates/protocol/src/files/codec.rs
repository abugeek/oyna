//! Payload codecs for the file-transfer messages (OYN1 types 20-25).
//!
//! Every integer is big-endian, like the rest of OYN1, and every payload sits
//! behind the standard 16-byte header. The byte layouts are frozen in
//! `docs/design/oyn1-wire.md` section 3.16 and mirrored by the golden bytes in
//! the tests below, so a field cannot move without the vector failing.
//!
//! ```text
//! 20 fileOffer   transfer_id u32, file_count u16, total_bytes u64,
//!                file_count × (size u64, name_len u16, name[name_len] UTF-8)
//! 21 fileReply   transfer_id u32, status u8, credit u32
//! 22 fileData    transfer_id u32, file_index u16, offset u64, bytes[1..=chunk]
//! 23 fileCredit  transfer_id u32, credit u32
//! 24 fileCancel  transfer_id u32, reason u8
//! 25 fileDone    transfer_id u32, status u8, saved_count u16
//! ```
//!
//! There is no checksum field in v1: the control connection is TLS, so every
//! byte is already authenticated end to end (plan 06, "Integrity"). A viewer
//! and host that want an application-level check compare sizes and the bytes
//! they wrote; the receiver refuses a transfer whose declared sizes are not
//! consistent with the bytes it accepted.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ProtocolError;

/// Fixed part of a `fileOffer`: `transfer_id`, `file_count`, `total_bytes`.
pub const OFFER_HEADER_LEN: usize = 14;
/// Length of a `fileReply` payload.
pub const REPLY_LEN: usize = 9;
/// Fixed part of a `fileData` payload: `transfer_id`, `file_index`, `offset`.
pub const DATA_HEADER_LEN: usize = 14;
/// Length of a `fileCredit` payload.
pub const CREDIT_LEN: usize = 8;
/// Length of a `fileCancel` payload.
pub const CANCEL_LEN: usize = 5;
/// Length of a `fileDone` payload.
pub const DONE_LEN: usize = 7;

/// Answer to a `fileOffer` (wire status byte of `fileReply`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplyStatus {
    /// The host will take the transfer; `credit` says how much may be sent.
    Accepted = 0,
    /// The person at the host declined, or the host is not taking files.
    Declined = 1,
    /// This viewer has no file permission.
    NoPermission = 2,
    /// A per-file size, the transfer total, or the file count is over a limit.
    TooLarge = 3,
    /// The destination volume would drop below the free-space floor.
    NoSpace = 4,
    /// A file name is unusable (traversal, separators, control characters).
    BadName = 5,
    /// A transfer is already running in this session.
    Busy = 6,
}

impl ReplyStatus {
    /// Wire byte for this status.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting statuses this crate does not name.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Accepted),
            1 => Some(Self::Declined),
            2 => Some(Self::NoPermission),
            3 => Some(Self::TooLarge),
            4 => Some(Self::NoSpace),
            5 => Some(Self::BadName),
            6 => Some(Self::Busy),
            _ => None,
        }
    }
}

/// Final status of a transfer (wire status byte of `fileDone`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DoneStatus {
    /// Every offered file was saved.
    Ok = 0,
    /// Some files were saved, then the transfer stopped.
    Partial = 1,
    /// Nothing usable was saved.
    Failed = 2,
}

impl DoneStatus {
    /// Wire byte for this status.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting statuses this crate does not name.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Ok),
            1 => Some(Self::Partial),
            2 => Some(Self::Failed),
            _ => None,
        }
    }
}

/// Why a transfer stopped (wire reason byte of `fileCancel`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CancelReason {
    /// The viewer's person cancelled.
    User = 0,
    /// A protocol or disk error.
    Error = 1,
    /// The session went away.
    Disconnect = 2,
}

impl CancelReason {
    /// Wire byte for this reason.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting reasons this crate does not name.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::User),
            1 => Some(Self::Error),
            2 => Some(Self::Disconnect),
            _ => None,
        }
    }
}

/// One file inside a `fileOffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedFile {
    /// Declared size in bytes; `0` is a valid empty file.
    pub size: u64,
    /// Name as sent on the wire, before validation.
    pub name: String,
}

/// Decoded `fileOffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOffer {
    pub transfer_id: u32,
    pub file_count: u16,
    /// Sum of every file's size; must equal the sum of [`OfferedFile::size`].
    pub total_bytes: u64,
    pub files: Vec<OfferedFile>,
}

impl FileOffer {
    /// Parse a `fileOffer` payload.
    ///
    /// Exactly `file_count` entries are read and trailing bytes are rejected,
    /// so a name length cannot be mistaken for the start of the next entry.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below the fixed header, `invalid_payload` for a
    /// non-UTF-8 name, a truncated entry, or trailing bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let transfer_id = read_u32(payload, 0).ok_or_else(|| short(OFFER_HEADER_LEN, payload))?;
        let file_count = read_u16(payload, 4).ok_or_else(|| short(OFFER_HEADER_LEN, payload))?;
        let total_bytes = read_u64(payload, 6).ok_or_else(|| short(OFFER_HEADER_LEN, payload))?;
        let mut offset = OFFER_HEADER_LEN;
        let mut files = Vec::with_capacity(usize::from(file_count));
        for _ in 0..file_count {
            let size = read_u64(payload, offset).ok_or_else(|| invalid("fileOffer"))?;
            let name_len =
                usize::from(read_u16(payload, offset + 8).ok_or_else(|| invalid("fileOffer"))?);
            let start = offset + 10;
            let end = start
                .checked_add(name_len)
                .ok_or_else(|| invalid("fileOffer"))?;
            let name = payload
                .get(start..end)
                .ok_or_else(|| invalid("fileOffer"))
                .and_then(|bytes| core::str::from_utf8(bytes).map_err(|_| invalid("fileOffer")))?;
            files.push(OfferedFile {
                size,
                name: String::from(name),
            });
            offset = end;
        }
        if offset != payload.len() {
            return Err(invalid("fileOffer"));
        }
        Ok(Self {
            transfer_id,
            file_count,
            total_bytes,
            files,
        })
    }

    /// Encode the payload. Used by a sender and by the tests.
    ///
    /// # Errors
    ///
    /// `invalid_payload` when `file_count` disagrees with `files`, a name is
    /// above 65,535 bytes, or the payload would exceed the framing limit.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        if usize::from(self.file_count) != self.files.len() {
            return Err(invalid("fileOffer"));
        }
        let mut payload = Vec::with_capacity(
            OFFER_HEADER_LEN
                + self
                    .files
                    .iter()
                    .map(|file| file.name.len() + 10)
                    .sum::<usize>(),
        );
        payload.extend_from_slice(&self.transfer_id.to_be_bytes());
        payload.extend_from_slice(&self.file_count.to_be_bytes());
        payload.extend_from_slice(&self.total_bytes.to_be_bytes());
        for file in &self.files {
            let name_len = u16::try_from(file.name.len()).map_err(|_| invalid("fileOffer"))?;
            payload.extend_from_slice(&file.size.to_be_bytes());
            payload.extend_from_slice(&name_len.to_be_bytes());
            payload.extend_from_slice(file.name.as_bytes());
        }
        if payload.len() > crate::header::MAX_OYN1_PAYLOAD {
            return Err(ProtocolError::LengthExceedsMax(payload.len()));
        }
        Ok(payload)
    }
}

/// Decoded `fileReply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileReply {
    pub transfer_id: u32,
    /// Raw status byte; [`ReplyStatus::from_wire`] names it.
    pub status: u8,
    /// Bytes the sender may put in flight.
    pub credit: u32,
}

impl FileReply {
    /// Encode the payload.
    #[must_use]
    pub fn encode(self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(REPLY_LEN);
        payload.extend_from_slice(&self.transfer_id.to_be_bytes());
        payload.push(self.status);
        payload.extend_from_slice(&self.credit.to_be_bytes());
        payload
    }

    /// Parse a payload; the length must be exactly [`REPLY_LEN`].
    ///
    /// # Errors
    ///
    /// `payload_too_short` or `invalid_payload` for the wrong length.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < REPLY_LEN {
            return Err(short(REPLY_LEN, payload));
        }
        if payload.len() != REPLY_LEN {
            return Err(invalid("fileReply"));
        }
        Ok(Self {
            transfer_id: read_u32(payload, 0).ok_or_else(|| short(REPLY_LEN, payload))?,
            status: payload[4],
            credit: read_u32(payload, 5).ok_or_else(|| short(REPLY_LEN, payload))?,
        })
    }
}

/// Decoded `fileData`, borrowed from the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileData<'a> {
    pub transfer_id: u32,
    pub file_index: u16,
    /// Byte offset of `bytes` inside the file; must equal the bytes received.
    pub offset: u64,
    pub bytes: &'a [u8],
}

impl<'a> FileData<'a> {
    /// Parse a payload.
    ///
    /// # Errors
    ///
    /// `payload_too_short` when the fixed header is incomplete. An empty body
    /// is rejected by the receiver, not here, so the codec stays a plain view.
    pub fn decode(payload: &'a [u8]) -> Result<Self, ProtocolError> {
        Ok(Self {
            transfer_id: read_u32(payload, 0).ok_or_else(|| short(DATA_HEADER_LEN, payload))?,
            file_index: read_u16(payload, 4).ok_or_else(|| short(DATA_HEADER_LEN, payload))?,
            offset: read_u64(payload, 6).ok_or_else(|| short(DATA_HEADER_LEN, payload))?,
            bytes: payload.get(DATA_HEADER_LEN..).unwrap_or_default(),
        })
    }

    /// Encode a payload with `bytes` as the body.
    ///
    /// # Errors
    ///
    /// `length_exceeds_max` when the body cannot fit a frame.
    pub fn encode(
        transfer_id: u32,
        file_index: u16,
        offset: u64,
        bytes: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let mut payload = Vec::with_capacity(DATA_HEADER_LEN + bytes.len());
        payload.extend_from_slice(&transfer_id.to_be_bytes());
        payload.extend_from_slice(&file_index.to_be_bytes());
        payload.extend_from_slice(&offset.to_be_bytes());
        payload.extend_from_slice(bytes);
        if payload.len() > crate::header::MAX_OYN1_PAYLOAD {
            return Err(ProtocolError::LengthExceedsMax(payload.len()));
        }
        Ok(payload)
    }
}

/// Encode a `fileCredit` payload.
#[must_use]
pub fn credit_payload(transfer_id: u32, credit: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(CREDIT_LEN);
    payload.extend_from_slice(&transfer_id.to_be_bytes());
    payload.extend_from_slice(&credit.to_be_bytes());
    payload
}

/// Decode a `fileCredit` payload: `transfer_id`, `credit`.
///
/// # Errors
///
/// `payload_too_short` or `invalid_payload` for the wrong length.
pub fn decode_credit(payload: &[u8]) -> Result<(u32, u32), ProtocolError> {
    if payload.len() < CREDIT_LEN {
        return Err(short(CREDIT_LEN, payload));
    }
    if payload.len() != CREDIT_LEN {
        return Err(invalid("fileCredit"));
    }
    Ok((
        read_u32(payload, 0).ok_or_else(|| short(CREDIT_LEN, payload))?,
        read_u32(payload, 4).ok_or_else(|| short(CREDIT_LEN, payload))?,
    ))
}

/// Encode a `fileCancel` payload.
#[must_use]
pub fn cancel_payload(transfer_id: u32, reason: CancelReason) -> Vec<u8> {
    let mut payload = Vec::with_capacity(CANCEL_LEN);
    payload.extend_from_slice(&transfer_id.to_be_bytes());
    payload.push(reason.wire_id());
    payload
}

/// Decode a `fileCancel` payload: `transfer_id`, `reason`.
///
/// # Errors
///
/// `payload_too_short` or `invalid_payload` for the wrong length.
pub fn decode_cancel(payload: &[u8]) -> Result<(u32, u8), ProtocolError> {
    if payload.len() < CANCEL_LEN {
        return Err(short(CANCEL_LEN, payload));
    }
    if payload.len() != CANCEL_LEN {
        return Err(invalid("fileCancel"));
    }
    Ok((
        read_u32(payload, 0).ok_or_else(|| short(CANCEL_LEN, payload))?,
        payload[4],
    ))
}

/// Encode a `fileDone` payload.
#[must_use]
pub fn done_payload(transfer_id: u32, status: DoneStatus, saved_count: u16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(DONE_LEN);
    payload.extend_from_slice(&transfer_id.to_be_bytes());
    payload.push(status.wire_id());
    payload.extend_from_slice(&saved_count.to_be_bytes());
    payload
}

/// Decoded `fileDone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileDone {
    pub transfer_id: u32,
    pub status: u8,
    pub saved_count: u16,
}

impl FileDone {
    /// Parse a payload; the length must be exactly [`DONE_LEN`].
    ///
    /// # Errors
    ///
    /// `payload_too_short` or `invalid_payload` for the wrong length.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < DONE_LEN {
            return Err(short(DONE_LEN, payload));
        }
        if payload.len() != DONE_LEN {
            return Err(invalid("fileDone"));
        }
        Ok(Self {
            transfer_id: read_u32(payload, 0).ok_or_else(|| short(DONE_LEN, payload))?,
            status: payload[4],
            saved_count: read_u16(payload, 5).ok_or_else(|| short(DONE_LEN, payload))?,
        })
    }
}

/// The transfer id of any file packet, when the payload is long enough.
///
/// A host that has to refuse an offer it cannot parse still answers with the
/// id it could read, so a viewer can match the refusal to its transfer.
#[must_use]
pub fn peek_transfer_id(payload: &[u8]) -> Option<u32> {
    read_u32(payload, 0)
}

fn short(needed: usize, payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind: "file",
        needed,
        actual: payload.len(),
    }
}

fn invalid(kind: &'static str) -> ProtocolError {
    ProtocolError::InvalidPayload { kind }
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    let value: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_be_bytes(value))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset.checked_add(8)?)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::files::MAX_NAME_BYTES;

    #[test]
    fn offer_golden_bytes_pin_the_field_order() {
        let offer = FileOffer {
            transfer_id: 0x0102_0304,
            file_count: 2,
            total_bytes: 7,
            files: alloc::vec![
                OfferedFile {
                    size: 3,
                    name: "a.txt".into(),
                },
                OfferedFile {
                    size: 4,
                    name: "b".into(),
                },
            ],
        };
        let payload = offer.encode().expect("encode");
        let hex = crate::vectors::encode_hex(&payload);
        // id | count | total | (size, len, name) | (size, len, name)
        assert_eq!(
            hex,
            "01020304 0002 0000000000000007 \
             0000000000000003 0005 612e747874 \
             0000000000000004 0001 62"
                .replace(' ', "")
        );
        assert_eq!(FileOffer::decode(&payload).expect("decode"), offer);
    }

    #[test]
    fn offer_rejects_trailing_and_truncated_bytes() {
        let payload = FileOffer {
            transfer_id: 1,
            file_count: 1,
            total_bytes: 1,
            files: alloc::vec![OfferedFile {
                size: 1,
                name: "x".into()
            }],
        }
        .encode()
        .expect("encode");

        let mut trailing = payload.clone();
        trailing.push(0);
        assert_eq!(
            FileOffer::decode(&trailing),
            Err(ProtocolError::InvalidPayload { kind: "fileOffer" })
        );
        assert_eq!(
            FileOffer::decode(&payload[..payload.len() - 1]),
            Err(ProtocolError::InvalidPayload { kind: "fileOffer" })
        );
        assert_eq!(
            FileOffer::decode(&payload[..6]),
            Err(ProtocolError::PayloadTooShort {
                kind: "file",
                needed: OFFER_HEADER_LEN,
                actual: 6
            })
        );
    }

    #[test]
    fn offer_rejects_a_name_that_is_not_utf8() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&2u16.to_be_bytes());
        payload.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(
            FileOffer::decode(&payload),
            Err(ProtocolError::InvalidPayload { kind: "fileOffer" })
        );
    }

    #[test]
    fn reply_credit_cancel_and_done_roundtrip() {
        let reply = FileReply {
            transfer_id: 0xdead_beef,
            status: ReplyStatus::BadName.wire_id(),
            credit: 1_048_576,
        };
        let payload = reply.encode();
        assert_eq!(payload.len(), REPLY_LEN);
        assert_eq!(crate::vectors::encode_hex(&payload), "deadbeef0500100000");
        assert_eq!(FileReply::decode(&payload).expect("reply"), reply);
        assert_eq!(ReplyStatus::from_wire(5), Some(ReplyStatus::BadName));
        assert_eq!(ReplyStatus::from_wire(9), None);

        let payload = credit_payload(7, 16_384);
        assert_eq!(crate::vectors::encode_hex(&payload), "0000000700004000");
        assert_eq!(decode_credit(&payload).expect("credit"), (7, 16_384));

        let payload = cancel_payload(7, CancelReason::Disconnect);
        assert_eq!(crate::vectors::encode_hex(&payload), "0000000702");
        assert_eq!(decode_cancel(&payload).expect("cancel"), (7, 2));

        let payload = done_payload(9, DoneStatus::Partial, 2);
        assert_eq!(crate::vectors::encode_hex(&payload), "00000009010002");
        let done = FileDone::decode(&payload).expect("done");
        assert_eq!(
            done,
            FileDone {
                transfer_id: 9,
                status: 1,
                saved_count: 2
            }
        );
        assert_eq!(DoneStatus::from_wire(1), Some(DoneStatus::Partial));
        assert_eq!(CancelReason::from_wire(2), Some(CancelReason::Disconnect));
    }

    #[test]
    fn data_carries_the_body_after_the_fourteen_byte_header() {
        let payload = FileData::encode(0x0102_0304, 1, 5, b"hello").expect("encode");
        assert_eq!(
            crate::vectors::encode_hex(&payload),
            "01020304 0001 0000000000000005 68656c6c6f".replace(' ', "")
        );
        let data = FileData::decode(&payload).expect("decode");
        assert_eq!(data.transfer_id, 0x0102_0304);
        assert_eq!(data.file_index, 1);
        assert_eq!(data.offset, 5);
        assert_eq!(data.bytes, b"hello");

        // An empty body parses; the receiver refuses it.
        let empty = FileData::encode(1, 0, 0, b"").expect("encode");
        assert_eq!(FileData::decode(&empty).expect("decode").bytes, b"");
        assert_eq!(
            FileData::decode(&empty[..10]),
            Err(ProtocolError::PayloadTooShort {
                kind: "file",
                needed: DATA_HEADER_LEN,
                actual: 10
            })
        );
    }

    #[test]
    fn fixed_length_payloads_reject_a_longer_payload() {
        let long = [0u8; REPLY_LEN + 1];
        assert_eq!(
            FileReply::decode(&long),
            Err(ProtocolError::InvalidPayload { kind: "fileReply" })
        );
        assert_eq!(
            decode_credit(&[0u8; CREDIT_LEN + 1]),
            Err(ProtocolError::InvalidPayload { kind: "fileCredit" })
        );
        assert_eq!(
            decode_cancel(&[0u8; CANCEL_LEN + 1]),
            Err(ProtocolError::InvalidPayload { kind: "fileCancel" })
        );
        assert_eq!(
            FileDone::decode(&[0u8; DONE_LEN + 1]),
            Err(ProtocolError::InvalidPayload { kind: "fileDone" })
        );
    }

    #[test]
    fn the_wire_name_limit_matches_the_u16_length_field() {
        assert_eq!(MAX_NAME_BYTES, 255);
        assert!(usize::from(u16::MAX) > MAX_NAME_BYTES);
    }
}
