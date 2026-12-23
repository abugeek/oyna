//! The receiving half of a file transfer, without any I/O of its own.
//!
//! [`FileReceiver`] owns the verdict on every byte the viewer sends: which
//! transfer is current, which file index and offset are allowed next, how much
//! credit is outstanding, and when a transfer is complete. It never opens a
//! file, never writes one, and never touches a socket: the caller passes a
//! [`FileSink`] and gets the packets to send back. That is what makes the rules
//! (plan 06 section C) testable without a disk or a network, and what keeps the
//! Mac and Windows hosts sharing one implementation.
//!
//! Ordering is strict. `fileData` must carry the next expected offset of the
//! next expected file index, never more than the declared size, and never more
//! than the credit granted. Any violation stops the transfer: the partial file
//! is deleted through [`FileSink::abort`] and the viewer gets
//! `fileCancel(error)`. A transfer that cannot be attributed to the current one
//! (a wrong or stale `transfer_id`) is ignored instead, because cancelling a
//! transfer the host is not running would have nothing to clean up.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::header::{
    PacketType, TYPE_FILE_CANCEL, TYPE_FILE_CREDIT, TYPE_FILE_DATA, TYPE_FILE_DONE, TYPE_FILE_OFFER,
};

use super::codec::{
    CancelReason, DoneStatus, FileData, FileOffer, FileReply, ReplyStatus, cancel_payload,
    credit_payload, done_payload, peek_transfer_id,
};

use super::names::AcceptedNames;
use super::{FileLimits, MIN_FREE_AFTER_TRANSFER};

/// A packet the receiver wants the session to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutPacket {
    /// Packet type to put in the OYN1 header.
    pub kind: PacketType,
    /// Payload, without the header.
    pub payload: Vec<u8>,
}

impl OutPacket {
    fn new(kind: PacketType, payload: Vec<u8>) -> Self {
        Self { kind, payload }
    }

    /// The complete OYN1 frame, header included.
    #[must_use]
    pub fn frame(&self) -> Vec<u8> {
        crate::header::packet(self.kind.wire_id(), 0, &self.payload)
    }
}

/// Where a [`FileReceiver`] puts the bytes it accepts.
///
/// One sink instance serves one session and one transfer at a time. The
/// implementation owns the partial file: [`FileSink::abort`] deletes it, and so
/// must its own `Drop`, because a session can end without the receiver ever
/// being told (the engine task is aborted, the process exits).
pub trait FileSink: Send {
    /// Opens the destination for `file_index`, which will be called `name`.
    ///
    /// `transfer_id` names the partial file, so a leftover can be attributed.
    ///
    /// # Errors
    ///
    /// A [`SinkError`]; the transfer is cancelled.
    fn begin(&mut self, transfer_id: u32, file_index: u16, name: &str) -> Result<(), SinkError>;

    /// Appends `bytes` to the file opened by [`FileSink::begin`]. The receiver
    /// guarantees the offsets are consecutive and start at zero.
    ///
    /// # Errors
    ///
    /// A [`SinkError`]; the transfer is cancelled.
    fn write(&mut self, file_index: u16, bytes: &[u8]) -> Result<(), SinkError>;

    /// Completes the file: flush, `fsync`, mark it unopened, and give it a
    /// final name that does not overwrite anything. Returns the saved name.
    ///
    /// # Errors
    ///
    /// A [`SinkError`]; the transfer is cancelled.
    fn finish(&mut self, file_index: u16, size: u64) -> Result<String, SinkError>;

    /// Deletes the in-flight partial file of the current transfer, if any.
    /// Files already finished stay: they are complete and verified by size.
    fn abort(&mut self);

    /// Free bytes on the destination volume, used for the free-space floor.
    /// The default reports "unknown" so a sink without a volume still works.
    fn free_bytes(&self) -> u64 {
        u64::MAX
    }
}

/// Why a [`FileSink`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SinkError {
    /// The operating system refused an open, write, sync, or rename.
    Io,
    /// The destination volume is full.
    NoSpace,
}

impl SinkError {
    /// Short lower-case code for logs.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Io => "io",
            Self::NoSpace => "no_space",
        }
    }
}

/// One file the receiver plans to write.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedFile {
    /// Name already validated and NFC-normalised.
    name: String,
    size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Receiving,
}

/// The sans-IO receiving state machine.
#[derive(Debug, Clone)]
pub struct FileReceiver {
    limits: FileLimits,
    state: State,
    transfer_id: u32,
    files: Vec<PlannedFile>,
    next_index: u16,
    /// Bytes accepted for the current file.
    received: u64,
    /// Bytes accepted for the whole transfer; also what credit was consumed.
    accepted_total: u64,
    /// Total bytes the viewer may have sent, including credit granted since.
    granted: u64,
    /// Bytes written but not yet returned as `fileCredit`.
    pending_credit: u64,
    saved: u16,
    saved_names: Vec<String>,
    open: bool,
}

impl FileReceiver {
    /// A receiver with the plan's limits.
    #[must_use]
    pub fn new(limits: FileLimits) -> Self {
        Self {
            limits,
            state: State::Idle,
            transfer_id: 0,
            files: Vec::new(),
            next_index: 0,
            received: 0,
            accepted_total: 0,
            granted: 0,
            pending_credit: 0,
            saved: 0,
            saved_names: Vec::new(),
            open: false,
        }
    }

    /// A receiver with the defaults the capability JSON advertises.
    #[must_use]
    pub fn with_defaults() -> Self {
        Self::new(FileLimits::default())
    }

    /// The limits this receiver enforces.
    #[must_use]
    pub const fn limits(&self) -> FileLimits {
        self.limits
    }

    /// Whether a transfer is in progress.
    #[must_use]
    pub fn is_receiving(&self) -> bool {
        self.state == State::Receiving
    }

    /// The current transfer's id, or `None`.
    #[must_use]
    pub fn active_transfer(&self) -> Option<u32> {
        (self.state == State::Receiving).then_some(self.transfer_id)
    }

    /// Names saved in the current or most recently finished transfer.
    ///
    /// Cleared when the next offer is accepted, so a host can report what the
    /// last transfer wrote after the receiver has gone back to idle.
    #[must_use]
    pub fn saved_names(&self) -> &[String] {
        &self.saved_names
    }

    /// Handles one file packet and returns what to send back.
    ///
    /// Types this receiver never sees from a viewer, and every non-file type,
    /// produce no output.
    pub fn on_packet(
        &mut self,
        kind: u8,
        payload: &[u8],
        sink: &mut dyn FileSink,
    ) -> Vec<OutPacket> {
        match kind {
            TYPE_FILE_OFFER => self.on_offer(payload, sink),
            TYPE_FILE_DATA => self.on_data(payload, sink),
            TYPE_FILE_CANCEL => {
                self.on_peer_cancel(payload, sink);
                Vec::new()
            }
            TYPE_FILE_CREDIT | TYPE_FILE_DONE if self.is_receiving() => {
                // Host-to-viewer types echoed back at the host are a protocol
                // violation of the same class as a bad offset.
                self.fail(sink, CancelReason::Error)
            }
            _ => Vec::new(),
        }
    }

    /// Checks an offer without accepting it, so a person is only asked about
    /// one that could be saved.
    ///
    /// # Errors
    ///
    /// The refusal to send back, the same one [`Self::on_packet`] would give.
    pub fn check_offer(&self, payload: &[u8], sink: &dyn FileSink) -> Result<FileOffer, OutPacket> {
        self.vet_offer(payload, sink).map(|(offer, _files)| offer)
    }

    /// Stops the transfer without a reply, for session teardown.
    ///
    /// The engine calls this when the connection ends; the sink deletes the
    /// partial even if it cannot be called (see [`FileSink`]).
    pub fn abort(&mut self, sink: &mut dyn FileSink) {
        if self.state == State::Receiving {
            sink.abort();
        }
        self.reset();
    }

    fn reset(&mut self) {
        self.state = State::Idle;
        self.transfer_id = 0;
        self.files.clear();
        self.next_index = 0;
        self.received = 0;
        self.accepted_total = 0;
        self.granted = 0;
        self.pending_credit = 0;
        self.saved = 0;
        self.open = false;
    }

    fn vet_offer(
        &self,
        payload: &[u8],
        sink: &dyn FileSink,
    ) -> Result<(FileOffer, Vec<PlannedFile>), OutPacket> {
        let Ok(offer) = FileOffer::decode(payload) else {
            // The offer is unreadable, so there is nothing to clean up; answer
            // the id that could be read so the viewer can match the refusal.
            let id = peek_transfer_id(payload).unwrap_or(0);
            return Err(reply(id, ReplyStatus::Declined, 0));
        };
        if self.is_receiving() {
            return Err(reply(offer.transfer_id, ReplyStatus::Busy, 0));
        }
        match self.plan(&offer, sink) {
            Ok(files) => Ok((offer, files)),
            Err(status) => Err(reply(offer.transfer_id, status, 0)),
        }
    }

    fn on_offer(&mut self, payload: &[u8], sink: &mut dyn FileSink) -> Vec<OutPacket> {
        let (offer, files) = match self.vet_offer(payload, sink) {
            Ok(vetted) => vetted,
            Err(refusal) => return vec![refusal],
        };
        let id = offer.transfer_id;

        self.state = State::Receiving;
        self.transfer_id = id;
        self.files = files;
        self.next_index = 0;
        self.received = 0;
        self.accepted_total = 0;
        self.pending_credit = 0;
        self.saved = 0;
        self.saved_names.clear();
        self.open = false;
        self.granted = u64::from(self.limits.window);

        let mut out = vec![reply(id, ReplyStatus::Accepted, self.limits.window)];
        // An empty file completes at the offer: there is nothing to wait for.
        out.extend(self.close_empty_files(sink));
        out
    }

    /// Validates an offer and turns it into the planned files, or the status
    /// the host must answer with.
    fn plan(
        &self,
        offer: &FileOffer,
        sink: &dyn FileSink,
    ) -> Result<Vec<PlannedFile>, ReplyStatus> {
        let count = usize::from(offer.file_count);
        if count == 0 || offer.file_count > self.limits.max_files || count != offer.files.len() {
            return Err(ReplyStatus::TooLarge);
        }
        if offer.total_bytes > self.limits.max_transfer_bytes {
            return Err(ReplyStatus::TooLarge);
        }
        let mut declared_total = 0u64;
        for file in &offer.files {
            if file.size > self.limits.max_file_bytes {
                return Err(ReplyStatus::TooLarge);
            }
            declared_total = declared_total.saturating_add(file.size);
        }
        // A total that disagrees with the file list is a malformed offer, and
        // the transfer's size accounting would be a lie either way.
        if declared_total != offer.total_bytes {
            return Err(ReplyStatus::TooLarge);
        }

        let mut names = AcceptedNames::default();
        for file in &offer.files {
            names
                .push(&file.name)
                .map_err(|_error| ReplyStatus::BadName)?;
        }

        let free = sink.free_bytes();
        if free != u64::MAX && free.saturating_sub(offer.total_bytes) < self.min_free() {
            return Err(ReplyStatus::NoSpace);
        }

        Ok(names
            .as_slice()
            .iter()
            .zip(offer.files.iter())
            .map(|(name, file)| PlannedFile {
                name: name.clone(),
                size: file.size,
            })
            .collect())
    }

    fn min_free(&self) -> u64 {
        self.limits.min_free_after.max(MIN_FREE_AFTER_TRANSFER)
    }

    fn on_data(&mut self, payload: &[u8], sink: &mut dyn FileSink) -> Vec<OutPacket> {
        let data = match FileData::decode(payload) {
            Ok(data) => data,
            Err(_error) => {
                // Only abort an active transfer when the malformed packet
                // actually belongs to it; stale or foreign transfer ids must
                // not kill an unrelated in-flight transfer.
                let peeked = peek_transfer_id(payload);
                if !self.is_receiving() || peeked != Some(self.transfer_id) {
                    return Vec::new();
                }
                return self.fail_with_id(self.transfer_id, sink, CancelReason::Error);
            }
        };
        if !self.is_receiving() || data.transfer_id != self.transfer_id {
            // A stale or unknown transfer has nothing to clean up; the viewer
            // gets no reply and the host keeps its files untouched.
            return Vec::new();
        }
        let Some(file) = self.files.get(usize::from(self.next_index)) else {
            return self.fail(sink, CancelReason::Error);
        };
        let length = data.bytes.len() as u64;
        if data.file_index != self.next_index
            || data.offset != self.received
            || data.bytes.is_empty()
            || u64::from(self.limits.chunk) < length
            || self.received.saturating_add(length) > file.size
            || self.accepted_total.saturating_add(length) > self.granted
        {
            return self.fail(sink, CancelReason::Error);
        }

        if !self.open {
            if sink
                .begin(self.transfer_id, self.next_index, &file.name)
                .is_err()
            {
                return self.fail(sink, CancelReason::Error);
            }
            self.open = true;
        }
        if sink.write(self.next_index, data.bytes).is_err() {
            return self.fail(sink, CancelReason::Error);
        }
        self.received += length;
        self.accepted_total += length;
        self.pending_credit += length;

        let mut out = Vec::new();
        if self.received == file.size {
            let size = file.size;
            match sink.finish(self.next_index, size) {
                Ok(name) => {
                    self.saved += 1;
                    self.saved_names.push(name);
                }
                Err(_error) => return self.fail(sink, CancelReason::Error),
            }
            self.open = false;
            self.next_index += 1;
            self.received = 0;
        }
        out.extend(self.flush_credit());
        if usize::from(self.next_index) >= self.files.len() {
            out.extend(done(self.transfer_id, DoneStatus::Ok, self.saved));
            self.reset();
        } else {
            out.extend(self.close_empty_files(sink));
        }
        out
    }

    /// Creates and completes any empty files that are next in index order.
    fn close_empty_files(&mut self, sink: &mut dyn FileSink) -> Vec<OutPacket> {
        let mut out = Vec::new();
        while let Some(file) = self.files.get(usize::from(self.next_index)) {
            if file.size != 0 {
                break;
            }
            let name = file.name.clone();
            let opened = sink.begin(self.transfer_id, self.next_index, &name);
            let finished = opened.and_then(|()| sink.finish(self.next_index, 0));
            match finished {
                Ok(name) => {
                    self.saved += 1;
                    self.saved_names.push(name);
                }
                Err(_error) => return self.fail(sink, CancelReason::Error),
            }
            self.next_index += 1;
            self.received = 0;
        }
        if usize::from(self.next_index) >= self.files.len() && self.state == State::Receiving {
            // The last real file may have left credit unreturned; a sender that
            // is counting it must still see it before the completion.
            out.extend(self.flush_credit());
            out.extend(done(self.transfer_id, DoneStatus::Ok, self.saved));
            self.reset();
        }
        out
    }

    /// Returns the bytes written since the last grant, when the slid window is
    /// worth a packet (half the window) or the transfer is over.
    fn flush_credit(&mut self) -> Vec<OutPacket> {
        if self.pending_credit == 0 {
            return Vec::new();
        }
        let threshold = u64::from(self.limits.window / 2).max(1);
        if self.pending_credit < threshold && usize::from(self.next_index) < self.files.len() {
            return Vec::new();
        }
        let credit = u32::try_from(self.pending_credit).unwrap_or(u32::MAX);
        self.granted = self.granted.saturating_add(u64::from(credit));
        self.pending_credit = 0;
        vec![OutPacket::new(
            PacketType::FileCredit,
            credit_payload(self.transfer_id, credit),
        )]
    }

    fn on_peer_cancel(&mut self, payload: &[u8], sink: &mut dyn FileSink) {
        let Ok((id, _reason)) = super::codec::decode_cancel(payload) else {
            return;
        };
        if self.is_receiving() && id == self.transfer_id {
            sink.abort();
            self.reset();
        }
    }

    /// Cancels with `reason`, deleting the partial file.
    fn fail(&mut self, sink: &mut dyn FileSink, reason: CancelReason) -> Vec<OutPacket> {
        self.fail_with_id(self.transfer_id, sink, reason)
    }

    fn fail_with_id(
        &mut self,
        id: u32,
        sink: &mut dyn FileSink,
        reason: CancelReason,
    ) -> Vec<OutPacket> {
        sink.abort();
        self.reset();
        out_cancel(id, reason)
    }
}

fn out_cancel(id: u32, reason: CancelReason) -> Vec<OutPacket> {
    vec![OutPacket::new(
        PacketType::FileCancel,
        cancel_payload(id, reason),
    )]
}

fn reply(transfer_id: u32, status: ReplyStatus, credit: u32) -> OutPacket {
    OutPacket::new(
        PacketType::FileReply,
        FileReply {
            transfer_id,
            status: status.wire_id(),
            credit,
        }
        .encode(),
    )
}

fn done(transfer_id: u32, status: DoneStatus, saved: u16) -> Vec<OutPacket> {
    vec![OutPacket::new(
        PacketType::FileDone,
        done_payload(transfer_id, status, saved),
    )]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::files::codec::{OfferedFile, decode_credit};
    use crate::files::{
        DEFAULT_CHUNK_BYTES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_FILES, DEFAULT_MAX_TRANSFER_BYTES,
        DEFAULT_WINDOW_BYTES,
    };
    use alloc::collections::BTreeMap;
    use alloc::string::ToString;

    /// A sink that keeps everything in memory, so the state machine can be
    /// checked without a filesystem.
    #[derive(Debug, Default)]
    struct MemorySink {
        /// Finished files by saved name.
        files: BTreeMap<String, Vec<u8>>,
        /// The in-flight file: index, name, bytes.
        open: Option<(u16, String, Vec<u8>)>,
        begun: Vec<u16>,
        aborts: usize,
        free: u64,
        fail_begin: bool,
    }

    impl MemorySink {
        fn with_free(free: u64) -> Self {
            Self {
                free,
                ..Self::default()
            }
        }
    }

    impl FileSink for MemorySink {
        fn begin(
            &mut self,
            _transfer_id: u32,
            file_index: u16,
            name: &str,
        ) -> Result<(), SinkError> {
            if self.fail_begin {
                return Err(SinkError::Io);
            }
            assert!(self.open.is_none(), "one open file at a time");
            self.begun.push(file_index);
            self.open = Some((file_index, name.to_string(), Vec::new()));
            Ok(())
        }

        fn write(&mut self, file_index: u16, bytes: &[u8]) -> Result<(), SinkError> {
            let (index, _name, data) = self.open.as_mut().expect("open before write");
            assert_eq!(*index, file_index);
            data.extend_from_slice(bytes);
            Ok(())
        }

        fn finish(&mut self, file_index: u16, size: u64) -> Result<String, SinkError> {
            let (index, name, data) = self.open.take().expect("open before finish");
            assert_eq!(index, file_index);
            assert_eq!(data.len() as u64, size, "the sink sees every byte once");
            // Mirror the filesystem's collision naming.
            let mut saved = name.clone();
            let mut counter = 2;
            while self.files.contains_key(&saved) {
                saved = format!("{name} ({counter})");
                counter += 1;
            }
            self.files.insert(saved.clone(), data);
            Ok(saved)
        }

        fn abort(&mut self) {
            self.aborts += 1;
            self.open = None;
        }

        fn free_bytes(&self) -> u64 {
            self.free
        }
    }

    fn offer(id: u32, files: &[(&str, u64)]) -> Vec<u8> {
        let total = files.iter().map(|(_, size)| size).sum();
        FileOffer {
            transfer_id: id,
            file_count: files.len() as u16,
            total_bytes: total,
            files: files
                .iter()
                .map(|(name, size)| OfferedFile {
                    size: *size,
                    name: (*name).to_string(),
                })
                .collect(),
        }
        .encode()
        .expect("encode")
    }

    fn data(id: u32, index: u16, offset: u64, bytes: &[u8]) -> Vec<u8> {
        FileData::encode(id, index, offset, bytes).expect("encode")
    }

    /// Sends a whole chunk sequence for `bytes`, as a compliant viewer would.
    fn send_file(
        receiver: &mut FileReceiver,
        sink: &mut MemorySink,
        id: u32,
        index: u16,
        bytes: &[u8],
    ) -> Vec<OutPacket> {
        let mut out = Vec::new();
        for (chunk_index, chunk) in bytes.chunks(DEFAULT_CHUNK_BYTES as usize).enumerate() {
            let offset = (chunk_index * DEFAULT_CHUNK_BYTES as usize) as u64;
            out.extend(receiver.on_packet(TYPE_FILE_DATA, &data(id, index, offset, chunk), sink));
        }
        out
    }

    fn status(packet: &OutPacket) -> u8 {
        packet.payload[4]
    }

    #[test]
    fn a_whole_transfer_lands_byte_for_byte() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let first: Vec<u8> = (0..DEFAULT_CHUNK_BYTES + 7).map(|n| n as u8).collect();
        let second = b"second file".to_vec();

        let out = receiver.on_packet(
            TYPE_FILE_OFFER,
            &offer(11, &[("first.bin", first.len() as u64), ("notes.txt", 11)]),
            &mut sink,
        );
        assert_eq!(out.len(), 1, "one reply for the offer");
        assert_eq!(out[0].kind, PacketType::FileReply);
        assert_eq!(status(&out[0]), ReplyStatus::Accepted.wire_id());
        assert_eq!(
            u32::from_be_bytes(out[0].payload[5..9].try_into().unwrap()),
            DEFAULT_WINDOW_BYTES
        );

        let mut tail = send_file(&mut receiver, &mut sink, 11, 0, &first);
        tail.extend(send_file(&mut receiver, &mut sink, 11, 1, &second));

        assert_eq!(sink.files["first.bin"], first);
        assert_eq!(sink.files["notes.txt"], second);
        assert_eq!(sink.aborts, 0);
        assert!(!receiver.is_receiving());
        assert_eq!(receiver.saved_names(), ["first.bin", "notes.txt"]);

        let done = tail
            .iter()
            .find(|packet| packet.kind == PacketType::FileDone)
            .expect("a fileDone");
        assert_eq!(done.payload[4], DoneStatus::Ok.wire_id());
        assert_eq!(u16::from_be_bytes([done.payload[5], done.payload[6]]), 2);
    }

    #[test]
    fn a_trailing_empty_file_still_returns_the_last_credit() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(
            TYPE_FILE_OFFER,
            &offer(4, &[("data.bin", 10), ("marker", 0)]),
            &mut sink,
        );
        let mut out = receiver.on_packet(TYPE_FILE_DATA, &data(4, 0, 0, b"0123456789"), &mut sink);
        // The ten bytes are below the credit floor, so the credit that the
        // final chunk would otherwise hold back arrives before `fileDone`.
        let credit_at = out
            .iter()
            .position(|packet| packet.kind == PacketType::FileCredit)
            .expect("a final credit");
        let done_at = out
            .iter()
            .position(|packet| packet.kind == PacketType::FileDone)
            .expect("a completion");
        assert!(credit_at < done_at);
        assert_eq!(
            decode_credit(&out[credit_at].payload).expect("credit").1,
            10
        );
        assert_eq!(sink.files["data.bin"], b"0123456789");
        assert_eq!(sink.files["marker"], Vec::<u8>::new());
        out.clear();
    }

    #[test]
    fn an_empty_file_completes_at_the_offer() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(3, &[("empty", 0)]), &mut sink);
        assert_eq!(out.len(), 2, "reply and fileDone");
        assert_eq!(sink.files["empty"], Vec::<u8>::new());
        let done = &out[1];
        assert_eq!(done.kind, PacketType::FileDone);
        assert_eq!(done.payload[4], DoneStatus::Ok.wire_id());
        assert_eq!(u16::from_be_bytes([done.payload[5], done.payload[6]]), 1);
    }

    #[test]
    fn a_bad_name_is_refused_before_anything_is_written() {
        for name in [
            "../../etc/passwd",
            "/etc/passwd",
            "a/b",
            "a\\b",
            "..",
            "",
            ".hidden",
        ] {
            let mut receiver = FileReceiver::with_defaults();
            let mut sink = MemorySink::with_free(1 << 40);
            let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(5, &[(name, 4)]), &mut sink);
            assert_eq!(out.len(), 1, "{name:?}");
            assert_eq!(status(&out[0]), ReplyStatus::BadName.wire_id(), "{name:?}");
            assert!(sink.begun.is_empty(), "{name:?} must not be opened");
            assert!(!receiver.is_receiving());
        }
    }

    #[test]
    fn a_very_long_name_is_refused() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let long = "a".repeat(256);
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(5, &[(&long, 1)]), &mut sink);
        assert_eq!(status(&out[0]), ReplyStatus::BadName.wire_id());
    }

    #[test]
    fn a_duplicate_name_in_one_offer_is_refused() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let out = receiver.on_packet(
            TYPE_FILE_OFFER,
            &offer(5, &[("Report.pdf", 1), ("report.pdf", 1)]),
            &mut sink,
        );
        assert_eq!(status(&out[0]), ReplyStatus::BadName.wire_id());
    }

    #[test]
    fn sizes_and_counts_are_limited() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);

        // Per file.
        let out = receiver.on_packet(
            TYPE_FILE_OFFER,
            &offer(1, &[("big", DEFAULT_MAX_FILE_BYTES + 1)]),
            &mut sink,
        );
        assert_eq!(status(&out[0]), ReplyStatus::TooLarge.wire_id());

        // Whole transfer.
        let out = receiver.on_packet(
            TYPE_FILE_OFFER,
            &offer(1, &[("big", DEFAULT_MAX_TRANSFER_BYTES + 1)]),
            &mut sink,
        );
        assert_eq!(status(&out[0]), ReplyStatus::TooLarge.wire_id());

        // File count.
        let files: Vec<String> = (0..=DEFAULT_MAX_FILES).map(|n| format!("f{n}")).collect();
        let refs: Vec<(&str, u64)> = files.iter().map(|name| (name.as_str(), 0)).collect();
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &refs), &mut sink);
        assert_eq!(status(&out[0]), ReplyStatus::TooLarge.wire_id());

        // An empty offer is malformed, not acceptable.
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[]), &mut sink);
        assert_eq!(status(&out[0]), ReplyStatus::TooLarge.wire_id());
    }

    #[test]
    fn a_volume_without_room_is_refused() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(MIN_FREE_AFTER_TRANSFER + 5);
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        assert_eq!(status(&out[0]), ReplyStatus::NoSpace.wire_id());
    }

    #[test]
    fn a_second_offer_while_receiving_is_busy() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        let out = receiver.on_packet(TYPE_FILE_OFFER, &offer(2, &[("b", 1)]), &mut sink);
        assert_eq!(status(&out[0]), ReplyStatus::Busy.wire_id());
        assert_eq!(receiver.active_transfer(), Some(1));
    }

    #[test]
    fn out_of_order_and_overlong_data_cancels_and_deletes_the_partial() {
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("wrong offset", data(1, 0, 5, b"abc")),
            ("wrong index", data(1, 1, 0, b"abc")),
            ("past the size", data(1, 0, 0, b"abcdefghijkl")),
            ("empty body", data(1, 0, 0, b"")),
            ("replayed chunk", data(1, 0, 0, b"abc")),
        ];
        for (label, packet) in cases {
            let mut receiver = FileReceiver::with_defaults();
            let mut sink = MemorySink::with_free(1 << 40);
            receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
            // A legitimate first chunk opens the file.
            receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, b"abc"), &mut sink);
            let out = receiver.on_packet(TYPE_FILE_DATA, &packet, &mut sink);
            assert_eq!(out[0].kind, PacketType::FileCancel, "{label}");
            assert_eq!(out[0].payload[4], CancelReason::Error.wire_id(), "{label}");
            assert_eq!(sink.aborts, 1, "{label}");
            assert!(sink.files.is_empty(), "{label}");
            assert!(!receiver.is_receiving(), "{label}");
        }
    }

    #[test]
    fn a_chunk_larger_than_the_chunk_size_is_cancelled() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let size = u64::from(DEFAULT_CHUNK_BYTES) + 1;
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", size)]), &mut sink);
        let big = alloc::vec![0u8; usize::try_from(size).unwrap()];
        let out = receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, &big), &mut sink);
        assert_eq!(out[0].kind, PacketType::FileCancel);
    }

    #[test]
    fn credit_never_lets_more_than_the_window_be_in_flight() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        // No credit is returned until the floor (half the window) is reached,
        // so the first grants come only from writing.
        let size = u64::from(DEFAULT_WINDOW_BYTES) * 2;
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", size)]), &mut sink);
        assert_eq!(receiver.granted, u64::from(DEFAULT_WINDOW_BYTES));

        // Jump past the grant: the first data packet claims the whole window
        // has already been sent, which the receiver never granted.
        let out = receiver.on_packet(
            TYPE_FILE_DATA,
            &data(1, 0, 0, &alloc::vec![0u8; DEFAULT_CHUNK_BYTES as usize]),
            &mut sink,
        );
        assert!(
            out.iter()
                .all(|packet| packet.kind != PacketType::FileCredit)
        );

        // Push the transfer forward until a credit packet appears and check it
        // never exceeds what was written.
        let mut credit_total = 0u64;
        let mut written = u64::from(DEFAULT_CHUNK_BYTES);
        let mut offset = u64::from(DEFAULT_CHUNK_BYTES);
        loop {
            let out = receiver.on_packet(
                TYPE_FILE_DATA,
                &data(
                    1,
                    0,
                    offset,
                    &alloc::vec![0u8; DEFAULT_CHUNK_BYTES as usize],
                ),
                &mut sink,
            );
            written += u64::from(DEFAULT_CHUNK_BYTES);
            offset += u64::from(DEFAULT_CHUNK_BYTES);
            let mut saw_credit = false;
            for packet in out {
                if packet.kind == PacketType::FileCredit {
                    let (id, credit) = decode_credit(&packet.payload).expect("credit");
                    assert_eq!(id, 1);
                    credit_total += u64::from(credit);
                    saw_credit = true;
                }
            }
            assert!(
                credit_total <= written,
                "credit {credit_total} > written {written}"
            );
            if saw_credit {
                break;
            }
        }
        assert_eq!(credit_total, u64::from(DEFAULT_WINDOW_BYTES) / 2);
        // bytes in flight = granted - accepted <= window
        assert!(receiver.granted - receiver.accepted_total <= u64::from(DEFAULT_WINDOW_BYTES));
    }

    #[test]
    fn a_credit_overrun_is_cancelled_even_when_offsets_are_right() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        // A one-byte window: any chunk beyond the first byte is over the grant.
        receiver.limits.window = 1;
        receiver.limits.chunk = 4;
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 8)]), &mut sink);
        let out = receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, b"ab"), &mut sink);
        assert_eq!(out[0].kind, PacketType::FileCancel);
        assert!(sink.begun.is_empty(), "nothing was opened");
    }

    #[test]
    fn a_cancel_from_the_viewer_deletes_the_partial_and_stays_silent() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, b"abc"), &mut sink);
        assert!(sink.open.is_some());

        let out = receiver.on_packet(
            TYPE_FILE_CANCEL,
            &cancel_payload(1, CancelReason::User),
            &mut sink,
        );
        assert!(out.is_empty(), "a cancel is not echoed");
        assert_eq!(sink.aborts, 1);
        assert!(sink.files.is_empty());
        assert!(!receiver.is_receiving());
    }

    #[test]
    fn a_session_abort_deletes_the_partial() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, b"abc"), &mut sink);
        receiver.abort(&mut sink);
        assert_eq!(sink.aborts, 1);
        assert!(!receiver.is_receiving());
    }

    #[test]
    fn a_stale_transfer_id_is_ignored_rather_than_cancelled() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        let out = receiver.on_packet(TYPE_FILE_DATA, &data(9, 0, 0, b"abc"), &mut sink);
        assert_eq!(out, Vec::new());
        assert_eq!(sink.aborts, 0);
        assert_eq!(receiver.active_transfer(), Some(1));

        // A truncated/malformed fileData carrying a foreign transfer id must
        // also leave the active transfer untouched.
        let malformed_foreign = [0, 0, 0, 9, 0, 1];
        let out = receiver.on_packet(TYPE_FILE_DATA, &malformed_foreign, &mut sink);
        assert_eq!(out, Vec::new());
        assert_eq!(sink.aborts, 0);
        assert_eq!(receiver.active_transfer(), Some(1));
    }

    #[test]
    fn an_unreadable_offer_is_declined_with_the_id_it_could_read() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        let out = receiver.on_packet(TYPE_FILE_OFFER, &[0, 0, 0, 42, 0], &mut sink);
        assert_eq!(out[0].kind, PacketType::FileReply);
        assert_eq!(out[0].payload[0..4], [0, 0, 0, 42]);
        assert_eq!(status(&out[0]), ReplyStatus::Declined.wire_id());
        assert!(!receiver.is_receiving());
    }

    #[test]
    fn a_sink_failure_cancels_without_leaving_a_transfer() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        sink.fail_begin = true;
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        let out = receiver.on_packet(TYPE_FILE_DATA, &data(1, 0, 0, b"abc"), &mut sink);
        assert_eq!(out[0].kind, PacketType::FileCancel);
        assert_eq!(sink.aborts, 1);
        assert!(!receiver.is_receiving());
    }

    #[test]
    fn client_role_packets_from_a_viewer_are_cancelled_not_echoed() {
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::with_free(1 << 40);
        receiver.on_packet(TYPE_FILE_OFFER, &offer(1, &[("a", 10)]), &mut sink);
        let out = receiver.on_packet(TYPE_FILE_DONE, &[0, 0, 0, 1, 0, 0, 1], &mut sink);
        assert_eq!(out[0].kind, PacketType::FileCancel);
        assert_eq!(sink.aborts, 1);
    }
}
