//! File transfer between a viewer and a host (plan 06, section C).
//!
//! The table below is written for the first direction, viewer to host. Since
//! `CONTROL_RECEIVE_FILES` the host may also send: it then plays the viewer's
//! part (offer, data) and the viewer plays the host's part (reply, credit,
//! done), with [`HOST_TRANSFER_BIT`] set in the transfer id.
//!
//! The six messages are OYN1 packet types 20-25 and exist only after a host
//! advertises the `files` object in its `capabilities` document:
//!
//! | Type | Name | Direction | Payload |
//! |---|---|---|---|
//! | 20 | `fileOffer` | viewer → host | `transfer_id u32, file_count u16, total_bytes u64`, then per file `size u64, name_len u16, name[name_len]` |
//! | 21 | `fileReply` | host → viewer | `transfer_id u32, status u8, credit u32` |
//! | 22 | `fileData` | viewer → host | `transfer_id u32, file_index u16, offset u64, bytes[1..=chunk]` |
//! | 23 | `fileCredit` | host → viewer | `transfer_id u32, credit u32` |
//! | 24 | `fileCancel` | either | `transfer_id u32, reason u8` |
//! | 25 | `fileDone` | host → viewer | `transfer_id u32, status u8, saved_count u16` |
//!
//! Every integer is big-endian and every payload sits behind the standard
//! 16-byte OYN1 header; no existing packet type changes.
//!
//! # Rules
//!
//! - One active transfer per session; a second offer is answered `busy`.
//! - `fileData` must arrive in order: the declared offset must equal the bytes
//!   already received for that file index, and the file index must be the next
//!   one, so a viewer cannot skip, reorder, or reopen a file.
//! - A chunk is at most `chunk` bytes and must not pass the declared file size
//!   or the outstanding credit.
//! - A file is complete when `offset + len == size`; an empty file completes at
//!   the offer.
//! - Names are plain basenames in NFC (see [`names`]).
//! - Either side may cancel; the host deletes the partial file.
//!
//! # Integrity
//!
//! Version 1 has no checksum on the wire: the control connection is TLS, so
//! every byte is already authenticated and ordered end to end (plan 06,
//! "Integrity: TLS already authenticates every byte; no extra hash in v1").
//! The declared sizes are the consistency check: the receiver refuses a file
//! whose bytes do not add up to its declared size, and a test can hash the file
//! it finds on disk against the bytes it sent.
//!
//! # Sans-IO
//!
//! [`FileReceiver`] performs no I/O. It is handed a [`FileSink`] per packet and
//! returns the packets to send, so the same state machine runs on the Mac host,
//! the Windows host, and in tests with an in-memory sink. The Unix sink lives
//! in [`fs_unix`] behind the `std` feature.

pub mod codec;
pub mod names;
pub mod receiver;
pub mod risk;
pub mod sender;

#[cfg(all(unix, feature = "std"))]
pub mod fs_unix;

pub use codec::{
    CANCEL_LEN, CREDIT_LEN, CancelReason, DATA_HEADER_LEN, DONE_LEN, DoneStatus, FileData,
    FileDone, FileOffer, FileReply, OFFER_HEADER_LEN, OfferedFile, REPLY_LEN, ReplyStatus,
};
pub use names::{MAX_NAME_BYTES, NameError};
pub use receiver::{FileReceiver, FileSink, OutPacket, SinkError};
pub use risk::{RiskKind, WARNING, classify};
pub use sender::{
    ChunkRequest, FileSender, SendError, SendFile, SendLimits, SendPlanError, SenderEvent,
};

/// Set in the transfer id of every transfer the host starts (host to viewer).
///
/// The viewer's own transfers never set it, so a `fileCancel`, which either
/// side may send, always names its direction, and a viewer that sends and
/// receives at the same time keeps the two apart.
pub const HOST_TRANSFER_BIT: u32 = 0x8000_0000;

/// Whether a transfer id belongs to a transfer the host started.
#[must_use]
pub const fn is_host_transfer(transfer_id: u32) -> bool {
    transfer_id & HOST_TRANSFER_BIT != 0
}

/// Chunk size a host advertises and a viewer must not exceed (16 KiB).
pub const DEFAULT_CHUNK_BYTES: u32 = 16_384;
/// Initial and sliding credit window (1 MiB).
pub const DEFAULT_WINDOW_BYTES: u32 = 1_048_576;
/// Largest single file (4 GiB).
pub const DEFAULT_MAX_FILE_BYTES: u64 = 4_294_967_296;
/// Largest transfer total (16 GiB).
pub const DEFAULT_MAX_TRANSFER_BYTES: u64 = 17_179_869_184;
/// Most files in one transfer.
pub const DEFAULT_MAX_FILES: u16 = 256;
/// Refuse a transfer that would leave the destination volume below 2 GiB.
pub const MIN_FREE_AFTER_TRANSFER: u64 = 2 * 1024 * 1024 * 1024;

/// Limits one host enforces on incoming transfers.
///
/// The defaults are the owner-approved numbers in plan 06 section C and are
/// exactly what the capability JSON advertises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileLimits {
    /// Largest single file in bytes.
    pub max_file_bytes: u64,
    /// Largest sum of all files in one transfer.
    pub max_transfer_bytes: u64,
    /// Most files in one offer.
    pub max_files: u16,
    /// Largest `fileData` body the receiver accepts.
    pub chunk: u32,
    /// Credit window: the bytes a viewer may have in flight.
    pub window: u32,
    /// Free space that must remain on the destination after the transfer.
    pub min_free_after: u64,
}

impl Default for FileLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_transfer_bytes: DEFAULT_MAX_TRANSFER_BYTES,
            max_files: DEFAULT_MAX_FILES,
            chunk: DEFAULT_CHUNK_BYTES,
            window: DEFAULT_WINDOW_BYTES,
            min_free_after: MIN_FREE_AFTER_TRANSFER,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_are_the_owner_approved_numbers() {
        let limits = FileLimits::default();
        assert_eq!(limits.max_file_bytes, 4_294_967_296);
        assert_eq!(limits.max_transfer_bytes, 17_179_869_184);
        assert_eq!(limits.max_files, 256);
        assert_eq!(limits.chunk, 16_384);
        assert_eq!(limits.window, 1_048_576);
        assert_eq!(limits.min_free_after, 2 * 1024 * 1024 * 1024);
        // A chunk must fit the wire limit with the 14-byte data header.
        assert!(limits.chunk as usize + DATA_HEADER_LEN <= crate::header::MAX_OYN1_PAYLOAD);
    }

    #[test]
    fn every_file_type_is_a_new_type_byte() {
        use crate::header::PacketType;
        for (id, kind) in [
            (20, PacketType::FileOffer),
            (21, PacketType::FileReply),
            (22, PacketType::FileData),
            (23, PacketType::FileCredit),
            (24, PacketType::FileCancel),
            (25, PacketType::FileDone),
        ] {
            assert_eq!(kind.wire_id(), id);
            assert_eq!(PacketType::try_from(id), Ok(kind));
        }
        // None of them collides with a type that already shipped.
        assert_eq!(PacketType::try_from(19), Ok(PacketType::Approval));
        assert_eq!(PacketType::try_from(26), Ok(PacketType::CursorUpdate));
    }
}
