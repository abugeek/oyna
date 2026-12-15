//! The viewer half of file transfer, without I/O (plan 06 section C).
//!
//! The desktop viewer drives its own async sender in `oyna-viewer`. The phones
//! run their sessions in Swift and Kotlin, so they need the same rules without
//! Tokio: this state machine holds the offer, the credit window and the order
//! of chunks, and the shell only reads file bytes and writes packets.
//!
//! The rules it keeps are the receiver's contract, seen from the other side:
//!
//! - one `fileOffer`, then files in index order, each chunk at the offset the
//!   host expects and never larger than the advertised chunk;
//! - never more bytes in flight than the credit the host granted;
//! - an empty file is complete at the offer and sends no data;
//! - names are validated before anything is offered, so a name the host would
//!   refuse never reaches the wire.
//!
//! The shell's loop is: send [`FileSender::offer_packet`], feed every host
//! packet of types 21, 23, 24 and 25 to [`FileSender::on_packet`], and while
//! [`FileSender::next_chunk`] returns a request, read up to `max_len` bytes at
//! that position and send [`FileSender::data_packet`].

use alloc::string::String;
use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{
    TYPE_FILE_CANCEL, TYPE_FILE_CREDIT, TYPE_FILE_DATA, TYPE_FILE_DONE, TYPE_FILE_OFFER,
    TYPE_FILE_REPLY, packet,
};

use super::codec::{
    CancelReason, FileData, FileDone, FileOffer, FileReply, OfferedFile, ReplyStatus,
    cancel_payload, decode_cancel, decode_credit,
};
use super::names::{self, NameError};
use super::{DEFAULT_CHUNK_BYTES, DEFAULT_WINDOW_BYTES};

/// One file the person picked, as the phone knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendFile {
    /// The file's own name, before validation.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
}

/// The host's advertised limits, from its `files` capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendLimits {
    /// Largest single file in bytes.
    pub max_file_bytes: u64,
    /// Largest sum of all files.
    pub max_transfer_bytes: u64,
    /// Most files in one offer.
    pub max_files: u16,
    /// Largest `fileData` body; `0` means the default.
    pub chunk: u32,
}

/// Why a transfer was refused before anything was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendPlanError {
    /// No files were picked.
    NothingToSend,
    /// More files than the host takes at once.
    TooManyFiles {
        /// The host's limit.
        max: u16,
    },
    /// One file is larger than the host takes.
    FileTooLarge {
        /// Index of the file in the order given.
        index: usize,
    },
    /// The files together are larger than the host takes.
    TransferTooLarge,
    /// A name the host would refuse.
    BadName {
        /// Index of the file in the order given.
        index: usize,
        /// What is wrong with it.
        reason: NameError,
    },
}

/// What a host packet meant for the transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SenderEvent {
    /// The host took the offer; chunks may follow.
    Accepted,
    /// The host refused the offer; the raw `fileReply` status.
    Refused {
        /// Wire status; [`ReplyStatus::from_wire`] names it.
        status: u8,
    },
    /// More credit arrived.
    Credit,
    /// The host stopped the transfer; the raw `fileCancel` reason.
    HostCancelled {
        /// Wire reason; [`CancelReason::from_wire`] names it.
        reason: u8,
    },
    /// The host's verdict on what it saved.
    Done {
        /// Wire status; `DoneStatus::from_wire` names it.
        status: u8,
        /// How many files it saved.
        saved: u16,
    },
    /// The packet could not be read; the shell sends a cancel with
    /// [`CancelReason::Error`].
    Malformed,
    /// Not a packet for this transfer.
    Ignored,
}

/// Where the next chunk comes from and how much of it may be sent now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkRequest {
    /// File index in the offer.
    pub file_index: u16,
    /// Byte offset inside that file.
    pub offset: u64,
    /// Most bytes to read now: within the chunk, the file and the credit.
    pub max_len: u32,
}

/// Why [`FileSender::data_packet`] refused a chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// The transfer is not in a state to send data.
    NotSending,
    /// The chunk is not the one [`FileSender::next_chunk`] asked for, is
    /// empty, or is longer than allowed.
    OutOfOrder,
    /// The packet could not be framed.
    Protocol(ProtocolError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Offered,
    Sending,
    Finished,
}

/// A transfer from this phone to one host.
#[derive(Debug, Clone)]
pub struct FileSender {
    id: u32,
    files: Vec<OfferedFile>,
    total: u64,
    chunk: u32,
    state: State,
    file_index: usize,
    offset: u64,
    sent: u64,
    granted: u64,
}

impl FileSender {
    /// Validates the picked files against the host's limits.
    ///
    /// # Errors
    ///
    /// The first [`SendPlanError`] the selection violates.
    pub fn new(
        transfer_id: u32,
        picked: &[SendFile],
        limits: SendLimits,
    ) -> Result<Self, SendPlanError> {
        if picked.is_empty() {
            return Err(SendPlanError::NothingToSend);
        }
        if picked.len() > usize::from(limits.max_files) {
            return Err(SendPlanError::TooManyFiles {
                max: limits.max_files,
            });
        }
        let mut accepted: Vec<String> = Vec::with_capacity(picked.len());
        let mut files = Vec::with_capacity(picked.len());
        let mut total = 0u64;
        for (index, file) in picked.iter().enumerate() {
            let name = names::validate(&file.name)
                .map_err(|reason| SendPlanError::BadName { index, reason })?;
            if names::collides(&accepted, &name) {
                return Err(SendPlanError::BadName {
                    index,
                    reason: NameError::Duplicate,
                });
            }
            if file.size > limits.max_file_bytes {
                return Err(SendPlanError::FileTooLarge { index });
            }
            total = total.saturating_add(file.size);
            if total > limits.max_transfer_bytes {
                return Err(SendPlanError::TransferTooLarge);
            }
            accepted.push(name.clone());
            files.push(OfferedFile {
                size: file.size,
                name,
            });
        }
        let chunk = if limits.chunk == 0 {
            DEFAULT_CHUNK_BYTES
        } else {
            limits.chunk.clamp(1, DEFAULT_CHUNK_BYTES)
        };
        let mut sender = Self {
            id: transfer_id,
            files,
            total,
            chunk,
            state: State::Offered,
            file_index: 0,
            offset: 0,
            sent: 0,
            granted: 0,
        };
        sender.skip_finished_files();
        Ok(sender)
    }

    /// The transfer id on every packet.
    #[must_use]
    pub const fn transfer_id(&self) -> u32 {
        self.id
    }

    /// Sum of every file's size.
    #[must_use]
    pub const fn total_bytes(&self) -> u64 {
        self.total
    }

    /// Bytes handed to the shell so far.
    #[must_use]
    pub const fn sent_bytes(&self) -> u64 {
        self.sent
    }

    /// The names as offered, in NFC.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.files.iter().map(|file| file.name.clone()).collect()
    }

    /// Whether the host has ended the transfer or it was cancelled.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.state == State::Finished
    }

    /// Whether every byte has been handed out; the host's `fileDone` follows.
    #[must_use]
    pub fn all_sent(&self) -> bool {
        self.file_index >= self.files.len()
    }

    /// The `fileOffer` packet, framed.
    ///
    /// # Errors
    ///
    /// When the offer cannot fit one frame.
    pub fn offer_packet(&self) -> Result<Vec<u8>, ProtocolError> {
        let file_count = u16::try_from(self.files.len()).map_err(|_| {
            ProtocolError::InvalidPayload {
                kind: "fileOffer",
            }
        })?;
        let offer = FileOffer {
            transfer_id: self.id,
            file_count,
            total_bytes: self.total,
            files: self.files.clone(),
        };
        Ok(packet(TYPE_FILE_OFFER, 0, &offer.encode()?))
    }

    /// Applies one host packet.
    pub fn on_packet(&mut self, kind: u8, payload: &[u8]) -> SenderEvent {
        if self.state == State::Finished {
            return SenderEvent::Ignored;
        }
        match kind {
            TYPE_FILE_REPLY => {
                let Ok(reply) = FileReply::decode(payload) else {
                    return self.malformed();
                };
                if reply.transfer_id != self.id || self.state != State::Offered {
                    return SenderEvent::Ignored;
                }
                if reply.status == ReplyStatus::Accepted.wire_id() {
                    self.state = State::Sending;
                    self.granted = self.granted.saturating_add(u64::from(reply.credit));
                    SenderEvent::Accepted
                } else {
                    self.state = State::Finished;
                    SenderEvent::Refused {
                        status: reply.status,
                    }
                }
            }
            TYPE_FILE_CREDIT => {
                let Ok((id, credit)) = decode_credit(payload) else {
                    return self.malformed();
                };
                if id != self.id || self.state != State::Sending {
                    return SenderEvent::Ignored;
                }
                self.granted = self.granted.saturating_add(u64::from(credit));
                SenderEvent::Credit
            }
            TYPE_FILE_CANCEL => {
                let Ok((id, reason)) = decode_cancel(payload) else {
                    return self.malformed();
                };
                if id != self.id {
                    return SenderEvent::Ignored;
                }
                self.state = State::Finished;
                SenderEvent::HostCancelled { reason }
            }
            TYPE_FILE_DONE => {
                let Ok(done) = FileDone::decode(payload) else {
                    return self.malformed();
                };
                if done.transfer_id != self.id {
                    return SenderEvent::Ignored;
                }
                self.state = State::Finished;
                SenderEvent::Done {
                    status: done.status,
                    saved: done.saved_count,
                }
            }
            _ => SenderEvent::Ignored,
        }
    }

    /// The chunk the shell should read next, or `None` while it must wait
    /// for the reply or for credit, and once everything is sent.
    #[must_use]
    pub fn next_chunk(&self) -> Option<ChunkRequest> {
        if self.state != State::Sending {
            return None;
        }
        let file = self.files.get(self.file_index)?;
        let allowance = self.granted.saturating_sub(self.sent);
        if allowance == 0 {
            return None;
        }
        let want = (file.size - self.offset)
            .min(u64::from(self.chunk))
            .min(allowance);
        Some(ChunkRequest {
            file_index: u16::try_from(self.file_index).ok()?,
            offset: self.offset,
            max_len: u32::try_from(want).ok()?,
        })
    }

    /// Frames the bytes the shell read for the current request.
    ///
    /// # Errors
    ///
    /// [`SendError::OutOfOrder`] when the chunk is not the one asked for.
    pub fn data_packet(
        &mut self,
        file_index: u16,
        offset: u64,
        bytes: &[u8],
    ) -> Result<Vec<u8>, SendError> {
        let Some(request) = self.next_chunk() else {
            return Err(if self.state == State::Sending {
                SendError::OutOfOrder
            } else {
                SendError::NotSending
            });
        };
        let len = bytes.len() as u64;
        if file_index != request.file_index
            || offset != request.offset
            || bytes.is_empty()
            || len > u64::from(request.max_len)
        {
            return Err(SendError::OutOfOrder);
        }
        let payload =
            FileData::encode(self.id, file_index, offset, bytes).map_err(SendError::Protocol)?;
        self.sent = self.sent.saturating_add(len);
        self.offset += len;
        self.skip_finished_files();
        Ok(packet(TYPE_FILE_DATA, 0, &payload))
    }

    /// A `fileCancel` packet; the transfer is finished afterwards.
    pub fn cancel_packet(&mut self, reason: CancelReason) -> Vec<u8> {
        self.state = State::Finished;
        packet(TYPE_FILE_CANCEL, 0, &cancel_payload(self.id, reason))
    }

    /// Bytes the host may hold unacknowledged: the default window, used by
    /// shells that size a read buffer.
    #[must_use]
    pub const fn window_hint() -> u32 {
        DEFAULT_WINDOW_BYTES
    }

    fn skip_finished_files(&mut self) {
        while let Some(file) = self.files.get(self.file_index) {
            if self.offset < file.size {
                break;
            }
            self.file_index += 1;
            self.offset = 0;
        }
    }

    fn malformed(&mut self) -> SenderEvent {
        self.state = State::Finished;
        SenderEvent::Malformed
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::files::codec::{DoneStatus, credit_payload, done_payload};
    use crate::files::receiver::{FileReceiver, FileSink, OutPacket, SinkError};
    use crate::header::HEADER_SIZE;
    use crate::files::{DATA_HEADER_LEN, FileLimits};
    use alloc::collections::BTreeMap;
    use alloc::string::ToString;
    use alloc::vec;

    fn limits() -> SendLimits {
        SendLimits {
            max_file_bytes: 1 << 20,
            max_transfer_bytes: 2 << 20,
            max_files: 4,
            chunk: 16_384,
        }
    }

    fn file(name: &str, size: u64) -> SendFile {
        SendFile {
            name: name.to_string(),
            size,
        }
    }

    fn reply(id: u32, status: ReplyStatus, credit: u32) -> Vec<u8> {
        FileReply {
            transfer_id: id,
            status: status.wire_id(),
            credit,
        }
        .encode()
    }

    #[test]
    fn nothing_is_offered_for_an_empty_selection() {
        assert_eq!(
            FileSender::new(1, &[], limits()).unwrap_err(),
            SendPlanError::NothingToSend
        );
    }

    #[test]
    fn a_name_the_host_would_refuse_is_never_offered() {
        let error = FileSender::new(1, &[file("../a.txt", 3)], limits()).unwrap_err();
        assert!(matches!(error, SendPlanError::BadName { index: 0, .. }));
        let error =
            FileSender::new(1, &[file("A.txt", 1), file("a.TXT", 1)], limits()).unwrap_err();
        assert_eq!(
            error,
            SendPlanError::BadName {
                index: 1,
                reason: NameError::Duplicate
            }
        );
    }

    #[test]
    fn the_host_limits_are_checked_before_anything_is_sent() {
        let too_big = FileSender::new(1, &[file("a", (1 << 20) + 1)], limits()).unwrap_err();
        assert_eq!(too_big, SendPlanError::FileTooLarge { index: 0 });
        let total = FileSender::new(
            1,
            &[file("a", 1 << 20), file("b", 1 << 20), file("c", 1)],
            limits(),
        )
        .unwrap_err();
        assert_eq!(total, SendPlanError::TransferTooLarge);
        let many: Vec<SendFile> = (0..5).map(|i| file(&alloc::format!("f{i}"), 1)).collect();
        assert_eq!(
            FileSender::new(1, &many, limits()).unwrap_err(),
            SendPlanError::TooManyFiles { max: 4 }
        );
    }

    #[test]
    fn no_data_before_the_host_accepts() {
        let mut sender = FileSender::new(7, &[file("a.txt", 10)], limits()).unwrap();
        assert_eq!(sender.next_chunk(), None);
        assert_eq!(
            sender.data_packet(0, 0, b"x").unwrap_err(),
            SendError::NotSending
        );
        assert_eq!(
            sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 4)),
            SenderEvent::Accepted
        );
        assert_eq!(
            sender.next_chunk(),
            Some(ChunkRequest {
                file_index: 0,
                offset: 0,
                max_len: 4
            })
        );
    }

    #[test]
    fn a_refusal_ends_the_transfer() {
        let mut sender = FileSender::new(7, &[file("a.txt", 10)], limits()).unwrap();
        let event = sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::NoSpace, 0));
        assert_eq!(
            event,
            SenderEvent::Refused {
                status: ReplyStatus::NoSpace.wire_id()
            }
        );
        assert!(sender.is_finished());
        assert_eq!(sender.next_chunk(), None);
    }

    #[test]
    fn another_transfers_packets_are_ignored() {
        let mut sender = FileSender::new(7, &[file("a.txt", 10)], limits()).unwrap();
        assert_eq!(
            sender.on_packet(TYPE_FILE_REPLY, &reply(8, ReplyStatus::Accepted, 99)),
            SenderEvent::Ignored
        );
        assert_eq!(
            sender.on_packet(TYPE_FILE_CREDIT, &credit_payload(7, 99)),
            SenderEvent::Ignored,
            "credit before the reply means nothing"
        );
    }

    #[test]
    fn a_short_reply_stops_the_transfer() {
        let mut sender = FileSender::new(7, &[file("a.txt", 10)], limits()).unwrap();
        assert_eq!(
            sender.on_packet(TYPE_FILE_REPLY, &[0, 0]),
            SenderEvent::Malformed
        );
        assert!(sender.is_finished());
    }

    #[test]
    fn the_credit_window_is_never_exceeded() {
        let mut sender = FileSender::new(7, &[file("a.bin", 100)], limits()).unwrap();
        sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 30));
        let request = sender.next_chunk().unwrap();
        assert_eq!(request.max_len, 30);
        sender.data_packet(0, 0, &[1u8; 30]).unwrap();
        assert_eq!(sender.next_chunk(), None, "waits for credit");
        assert_eq!(
            sender.data_packet(0, 30, &[1u8; 1]).unwrap_err(),
            SendError::OutOfOrder
        );
        assert_eq!(
            sender.on_packet(TYPE_FILE_CREDIT, &credit_payload(7, 200)),
            SenderEvent::Credit
        );
        assert_eq!(sender.next_chunk().unwrap().max_len, 70);
    }

    #[test]
    fn a_chunk_out_of_place_or_too_long_is_refused() {
        let mut sender = FileSender::new(7, &[file("a.bin", 100)], limits()).unwrap();
        sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 1000));
        assert_eq!(
            sender.data_packet(0, 5, b"abc").unwrap_err(),
            SendError::OutOfOrder
        );
        assert_eq!(
            sender.data_packet(0, 0, &[0u8; 101]).unwrap_err(),
            SendError::OutOfOrder
        );
        assert_eq!(
            sender.data_packet(0, 0, &[]).unwrap_err(),
            SendError::OutOfOrder
        );
    }

    #[test]
    fn empty_files_send_no_data() {
        let mut sender =
            FileSender::new(7, &[file("empty", 0), file("b", 3), file("z", 0)], limits()).unwrap();
        sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 1000));
        let request = sender.next_chunk().unwrap();
        assert_eq!(request.file_index, 1);
        sender.data_packet(1, 0, b"abc").unwrap();
        assert!(sender.all_sent());
        assert_eq!(sender.next_chunk(), None);
    }

    #[test]
    fn the_host_verdict_finishes_the_transfer() {
        let mut sender = FileSender::new(7, &[file("a", 1)], limits()).unwrap();
        sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 10));
        sender.data_packet(0, 0, b"a").unwrap();
        let event = sender.on_packet(TYPE_FILE_DONE, &done_payload(7, DoneStatus::Ok, 1));
        assert_eq!(
            event,
            SenderEvent::Done {
                status: DoneStatus::Ok.wire_id(),
                saved: 1
            }
        );
        assert!(sender.is_finished());
    }

    #[test]
    fn a_local_cancel_frames_a_cancel_and_stops() {
        let mut sender = FileSender::new(7, &[file("a", 50)], limits()).unwrap();
        sender.on_packet(TYPE_FILE_REPLY, &reply(7, ReplyStatus::Accepted, 10));
        let frame = sender.cancel_packet(CancelReason::User);
        assert_eq!(frame[4], TYPE_FILE_CANCEL);
        assert_eq!(decode_cancel(&frame[HEADER_SIZE..]).unwrap(), (7, 0));
        assert!(sender.is_finished());
        assert_eq!(sender.next_chunk(), None);
    }

    /// In-memory sink for the round trip with the real receiver.
    #[derive(Default)]
    struct Memory {
        files: BTreeMap<String, Vec<u8>>,
        open: Option<(String, Vec<u8>)>,
    }

    impl FileSink for Memory {
        fn begin(&mut self, _id: u32, _index: u16, name: &str) -> Result<(), SinkError> {
            self.open = Some((name.to_string(), Vec::new()));
            Ok(())
        }
        fn write(&mut self, _index: u16, bytes: &[u8]) -> Result<(), SinkError> {
            self.open
                .as_mut()
                .ok_or(SinkError::Io)?
                .1
                .extend_from_slice(bytes);
            Ok(())
        }
        fn finish(&mut self, _index: u16, _size: u64) -> Result<String, SinkError> {
            let (name, bytes) = self.open.take().ok_or(SinkError::Io)?;
            self.files.insert(name.clone(), bytes);
            Ok(name)
        }
        fn abort(&mut self) {
            self.open = None;
        }
    }

    #[test]
    fn a_round_trip_with_the_host_receiver_saves_every_byte() {
        let contents: Vec<Vec<u8>> = vec![
            (0..40_000u32).map(|i| (i % 251) as u8).collect(),
            Vec::new(),
            b"hello".to_vec(),
        ];
        let picked = [
            file("photo.jpg", contents[0].len() as u64),
            file("empty.txt", 0),
            file("note.txt", 5),
        ];
        let mut sender = FileSender::new(42, &picked, limits()).unwrap();
        let mut receiver = FileReceiver::new(FileLimits::default());
        let mut sink = Memory::default();
        let mut outbox: Vec<OutPacket> = Vec::new();

        let offer = sender.offer_packet().unwrap();
        outbox.extend(receiver.on_packet(offer[4], &offer[HEADER_SIZE..], &mut sink));
        let mut verdict = None;
        for _ in 0..1000 {
            for out in core::mem::take(&mut outbox) {
                match sender.on_packet(out.kind.wire_id(), &out.payload) {
                    SenderEvent::Done { status, saved } => verdict = Some((status, saved)),
                    SenderEvent::Refused { .. }
                    | SenderEvent::HostCancelled { .. }
                    | SenderEvent::Malformed => panic!("transfer failed"),
                    _ => {}
                }
            }
            if verdict.is_some() {
                break;
            }
            while let Some(request) = sender.next_chunk() {
                let file = &contents[usize::from(request.file_index)];
                let start = usize::try_from(request.offset).unwrap();
                let end = start + request.max_len as usize;
                let frame = sender
                    .data_packet(request.file_index, request.offset, &file[start..end])
                    .unwrap();
                assert!(frame.len() - HEADER_SIZE <= DATA_HEADER_LEN + 16_384);
                outbox.extend(receiver.on_packet(frame[4], &frame[HEADER_SIZE..], &mut sink));
            }
        }
        assert_eq!(verdict, Some((DoneStatus::Ok.wire_id(), 3)));
        assert_eq!(sink.files.get("photo.jpg"), Some(&contents[0]));
        assert_eq!(sink.files.get("note.txt").map(Vec::as_slice), Some(&b"hello"[..]));
        assert_eq!(sink.files.get("empty.txt").map(Vec::len), Some(0));
    }
}
