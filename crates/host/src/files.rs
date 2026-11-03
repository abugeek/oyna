//! The session side of an incoming file transfer.
//!
//! This module is the policy seam between the engine and
//! [`oyna_protocol::FileReceiver`]: it decides whether this viewer may write
//! anything at all, hands the receiver its sink, and turns the receiver's
//! packets into frames the session loop sends. It never touches the filesystem
//! itself — that is [`crate::backend::FileSinkSource`] and the platform sink.
//!
//! Permission is checked here and only here. A viewer that is watch-only, or
//! one whose device record lacks [`oyna_core::Permissions::FILES`], is never
//! given a `FileReceiver`, so no path, no file and no directory is touched;
//! an offer is answered `noPermission` so the viewer can show an honest error
//! instead of waiting.
//!
//! Logs carry the transfer id, file counts and byte counts. They never carry a
//! file name or a path (plan 06, security checklist).

use oyna_protocol::files::{FileReceiver, FileSink, OutPacket, ReplyStatus};
use oyna_protocol::{FileLimits, FilesCapability, PacketType, TYPE_FILE_OFFER};

/// One session's file receiving state.
pub struct SessionFiles {
    receiver: FileReceiver,
    sink: Box<dyn FileSink>,
}

impl std::fmt::Debug for SessionFiles {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionFiles")
            .field("receiving", &self.receiver.is_receiving())
            .field("transfer", &self.receiver.active_transfer())
            .finish_non_exhaustive()
    }
}

impl SessionFiles {
    /// Wraps a sink for this session.
    #[must_use]
    pub fn new(sink: Box<dyn FileSink>) -> Self {
        Self {
            receiver: FileReceiver::with_defaults(),
            sink,
        }
    }

    /// The limits this session enforces and advertises.
    #[must_use]
    pub const fn limits(&self) -> FileLimits {
        self.receiver.limits()
    }

    /// The `files` object for this session's capabilities.
    #[must_use]
    pub fn capability(&self) -> FilesCapability {
        FilesCapability::from_limits(self.receiver.limits())
    }

    /// Handles one file packet.
    ///
    /// `allowed` is the session's current permission decision; when it is
    /// false an offer gets `noPermission` and nothing else is read, so a
    /// watch-only viewer can never create a file.
    pub fn handle(&mut self, kind: u8, payload: &[u8], allowed: bool) -> Vec<OutPacket> {
        if !allowed {
            return refusal(kind, payload);
        }
        self.receiver.on_packet(kind, payload, &mut *self.sink)
    }

    /// Names saved in the transfer that just finished (or is running).
    #[must_use]
    pub fn saved_names(&self) -> &[String] {
        self.receiver.saved_names()
    }

    /// Deletes the partial file at session end and drops the transfer.
    pub fn abort(&mut self) {
        self.receiver.abort(&mut *self.sink);
    }
}

/// The answer to an offer the person at the host declined.
///
/// Distinct from [`refusal`]: the viewer may send files in general, this
/// transfer was turned down, so the client can say "declined at the Mac"
/// instead of "this device has no file permission".
#[must_use]
pub fn decline(kind: u8, payload: &[u8]) -> Vec<OutPacket> {
    if kind != TYPE_FILE_OFFER {
        return Vec::new();
    }
    let transfer_id = oyna_protocol::files::codec::peek_transfer_id(payload).unwrap_or(0);
    vec![OutPacket {
        kind: PacketType::FileReply,
        payload: oyna_protocol::FileReply {
            transfer_id,
            status: ReplyStatus::Declined.wire_id(),
            credit: 0,
        }
        .encode(),
    }]
}

/// The answer to an offer from a viewer that may not send files.
///
/// Only an offer is answered: data and cancel packets from such a viewer are
/// ignored, because there is no transfer to cancel and replying would let an
/// unauthorised viewer make the host talk.
#[must_use]
pub fn refusal(kind: u8, payload: &[u8]) -> Vec<OutPacket> {
    if kind != TYPE_FILE_OFFER {
        return Vec::new();
    }
    let transfer_id = oyna_protocol::files::codec::peek_transfer_id(payload).unwrap_or(0);
    vec![OutPacket {
        kind: PacketType::FileReply,
        payload: oyna_protocol::FileReply {
            transfer_id,
            status: ReplyStatus::NoPermission.wire_id(),
            credit: 0,
        }
        .encode(),
    }]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::FileReply;
    use oyna_protocol::files::SinkError;
    use oyna_protocol::files::codec::{FileOffer, OfferedFile, ReplyStatus};

    #[derive(Debug, Default)]
    struct RejectingSink;

    impl FileSink for RejectingSink {
        fn begin(&mut self, _transfer: u32, _index: u16, _name: &str) -> Result<(), SinkError> {
            panic!("a refused viewer must never open a file");
        }
        fn write(&mut self, _index: u16, _bytes: &[u8]) -> Result<(), SinkError> {
            panic!("a refused viewer must never write");
        }
        fn finish(&mut self, _index: u16, _size: u64) -> Result<String, SinkError> {
            panic!("a refused viewer must never finish a file");
        }
        fn abort(&mut self) {}
    }

    fn offer(id: u32) -> Vec<u8> {
        FileOffer {
            transfer_id: id,
            file_count: 1,
            total_bytes: 3,
            files: vec![OfferedFile {
                size: 3,
                name: "notes.txt".into(),
            }],
        }
        .encode()
        .expect("encode")
    }

    #[test]
    fn a_refused_offer_is_answered_with_no_permission() {
        let mut files = SessionFiles::new(Box::new(RejectingSink));
        let out = files.handle(TYPE_FILE_OFFER, &offer(0x0102_0304), false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, PacketType::FileReply);
        let reply = FileReply::decode(&out[0].payload).expect("reply");
        assert_eq!(reply.transfer_id, 0x0102_0304);
        assert_eq!(reply.status, ReplyStatus::NoPermission.wire_id());
        assert_eq!(reply.credit, 0);
        assert!(!files.receiver.is_receiving());
    }

    #[test]
    fn a_declined_offer_is_answered_as_declined() {
        let out = decline(TYPE_FILE_OFFER, &offer(0x0102_0405));
        assert_eq!(out.len(), 1);
        let reply = FileReply::decode(&out[0].payload).expect("reply");
        assert_eq!(reply.transfer_id, 0x0102_0405);
        assert_eq!(reply.status, ReplyStatus::Declined.wire_id());
        assert_eq!(decline(TYPE_FILE_OFFER + 1, &[0; 8]).len(), 0);
    }

    #[test]
    fn refused_data_and_cancel_packets_are_ignored() {
        let mut files = SessionFiles::new(Box::new(RejectingSink));
        assert_eq!(
            files.handle(oyna_protocol::TYPE_FILE_DATA, &[0; 20], false),
            Vec::new()
        );
        assert_eq!(
            files.handle(oyna_protocol::TYPE_FILE_CANCEL, &[0; 5], false),
            Vec::new()
        );
    }
}
