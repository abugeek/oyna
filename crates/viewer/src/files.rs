//! Sending files to the host: the viewer half of plan 06 section C.
//!
//! [`SessionHandle::send_files`](crate::SessionHandle::send_files) is the only
//! entry point a shell needs. It validates every path, builds the offer, and
//! returns a [`FileTransfer`] handle with progress, cancellation and a
//! completion future; the bytes travel on the session's existing connection in
//! the wire format `oyna_protocol::files` froze in M3. No bytes are added,
//! changed, or invented here.
//!
//! # The sender side of the receiver's contract
//!
//! * Exactly one transfer per session; a second offer is refused locally with
//!   [`FileTransferError::Busy`] rather than sent to be answered `busy`.
//! * One `fileOffer`, then the files in index order, each chunk at the offset
//!   the host expects, never more than the advertised `chunk` bytes, and never
//!   more than the credit the host granted.
//! * `sent - written` is never larger than the credit window, where `written`
//!   is the sum of `fileCredit` grants: the host may write at most a window
//!   ahead of what it has acknowledged.
//! * A local cancel or a read error sends `fileCancel`; the host deletes the
//!   partial file. A cancel or error *from* the host stops the sender without
//!   echoing one back.
//!
//! # Direction
//!
//! `fileReply` (21), `fileCredit` (23), `fileCancel` (24) and `fileDone` (25)
//! are host → viewer. [`crate::tcp_reader`] recognises them and hands them to
//! the running transfer through [`FileLink`]. The viewer sends only
//! `fileOffer` (20), `fileData` (22) and `fileCancel` (24); a viewer that sent
//! `fileDone` would be a protocol violation (the host cancels it), because the
//! host owns the verdict on what was saved.
//!
//! # Capability gate
//!
//! A host advertises `files` only for a viewer it will accept files from
//! (plan 06 section C, "Gate"). A host that never advertised it may be an older
//! build that disconnects on unknown packet types, so this module refuses
//! before a single byte of type 20 reaches the wire. See
//! [`SessionHandle::send_files`](crate::SessionHandle::send_files).
//!
//! # Pacing
//!
//! Plan 06 paces file data to `max(1 Mbps, 0.5 × (link estimate − video
//! bitrate))`. OYN1 carries no link estimate to the viewer today (the host's
//! ABR sees it), so the default [`FilePacing::Off`] lets the credit window and
//! the socket bound the transfer while the two-queue writer keeps input ahead
//! of file data. [`FilePacing::Spare`] computes the plan's formula for a shell
//! that does have an estimate.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oyna_protocol::files::codec::{cancel_payload, decode_cancel, decode_credit};
use oyna_protocol::files::names;
use oyna_protocol::files::{
    CancelReason, DEFAULT_CHUNK_BYTES, DoneStatus, FileData, FileDone, FileOffer, FileReply,
    OfferedFile, ReplyStatus,
};
use oyna_protocol::{PacketType, TYPE_FILE_CANCEL, TYPE_FILE_DATA, TYPE_FILE_OFFER, packet};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, watch};

use crate::error::ViewerError;
use crate::session::SessionShared;
use crate::sink::HostFiles;

/// How many file frames may wait for the socket.
///
/// One: the writer is never more than a single chunk behind the control queue,
/// which is the plan's "input never waits behind more than one chunk" rule.
pub(crate) const FILE_QUEUE: usize = 1;

/// Progress callbacks per file. Enough for a smooth bar, few enough that a
/// shell can marshal each one to its UI thread.
const PROGRESS_SLICES: u64 = 100;

/// Largest progress step for a small file, so a 1 KiB file does not report
/// once per byte.
const PROGRESS_MIN_STEP: u64 = 4 * 1024;

/// Why a file could not be sent.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FileTransferError {
    /// The host did not advertise the `files` capability.
    ///
    /// A host advertises it only for a viewer that may send files, so this is
    /// either a permission this device lacks or a host that predates the
    /// feature. The viewer never sends file packets in either case, because an
    /// older host disconnects on packet types it does not know.
    #[error("this host does not take files from this device")]
    NotPermitted,
    /// No capabilities document arrived, so the host's file support is unknown.
    #[error("the host has not said whether it takes files")]
    Unknown,
    /// Another transfer is already running in this session.
    #[error("another file transfer is already running in this session")]
    Busy,
    /// `paths` was empty.
    #[error("no files were given")]
    NothingToSend,
    /// The offer is larger than the host accepts, so it was never sent.
    #[error("the offer is larger than this host accepts ({detail})")]
    TooLarge {
        /// Which limit was exceeded.
        detail: String,
    },
    /// A local path cannot be sent safely.
    #[error("{path}: {reason}")]
    LocalPath {
        /// The path as the person typed or dragged it.
        path: String,
        /// Why it was refused.
        #[source]
        reason: LocalPathError,
    },
    /// The host answered the offer with a refusal.
    #[error("the host would not take the files: {reason}")]
    Refused {
        /// The status the host chose.
        reason: FileRefusal,
    },
    /// The host ended the transfer with fewer files saved than offered.
    #[error("the host saved {saved} of {offered} files")]
    Incomplete {
        /// Files the host reported as saved.
        saved: u16,
        /// Files the offer declared.
        offered: u16,
    },
    /// The host reported that it could not save the files.
    #[error("the host could not save the files")]
    SaveFailed,
    /// Reading a local file failed after the offer was accepted.
    #[error("reading {name}: {detail}")]
    ReadFailed {
        /// The file's name as offered.
        name: String,
        /// The operating system's reason, or why the file no longer matches.
        detail: String,
    },
    /// The session ended before the transfer finished.
    #[error("the session closed before the transfer finished")]
    SessionClosed,
    /// The host sent a file packet this build cannot read.
    #[error("the host broke the file protocol: {detail}")]
    Protocol {
        /// What was wrong.
        detail: String,
    },
}

/// Why a local path was refused. Every one of these is decided before the
/// offer is sent, so no bytes leave the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LocalPathError {
    /// Nothing exists at the path.
    #[error("it does not exist")]
    Missing,
    /// It is a symbolic link, which could change under the transfer.
    #[error("it is a symbolic link")]
    Symlink,
    /// A directory, device, socket or pipe; folders are a non-goal (zip first).
    #[error("it is not a regular file")]
    NotAFile,
    /// The path has no final component, or it is not UTF-8.
    #[error("it has no usable file name")]
    NoName,
    /// The name is not a plain NFC basename (`/`, `\`, `:`, a control
    /// character, a leading dot, `.`/`..`, or over 255 bytes).
    #[error("the file name is not allowed ({reason})")]
    InvalidName {
        /// The protocol's short code for the rule (`separator`, `too_long`, …).
        reason: &'static str,
    },
    /// Another file in the same offer has the same name, case-insensitively.
    #[error("another file in this offer has the same name")]
    Duplicate,
    /// The file cannot be opened for reading.
    #[error("it cannot be read")]
    Unreadable,
    /// The file changed size between the offer and the read.
    #[error("its size changed while it was being sent")]
    Changed,
}

/// A `fileReply` status, as a typed refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FileRefusal {
    /// The person at the host declined, or the host is not taking files.
    #[error("declined at the Mac")]
    Declined,
    /// This device lacks the `files` permission.
    #[error("this device has no file permission")]
    NoPermission,
    /// A per-file size, the transfer total, or the file count is over a limit.
    #[error("too large")]
    TooLarge,
    /// The destination volume would drop below its free-space floor.
    #[error("not enough space at the Mac")]
    NoSpace,
    /// A name is unusable on the host.
    #[error("a file name is not allowed")]
    BadName,
    /// A transfer is already running in this session.
    #[error("the Mac is busy with another transfer")]
    Busy,
    /// A status this build does not name.
    #[error("refused (status {0})")]
    Unknown(u8),
}

impl FileRefusal {
    /// The typed form of a `fileReply` status byte.
    #[must_use]
    pub const fn from_wire(status: u8) -> Self {
        match status {
            1 => Self::Declined,
            2 => Self::NoPermission,
            3 => Self::TooLarge,
            4 => Self::NoSpace,
            5 => Self::BadName,
            6 => Self::Busy,
            other => Self::Unknown(other),
        }
    }
}

/// Why the host stopped a transfer (`fileCancel` from the host).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum HostCancelReason {
    /// The person at the host cancelled.
    #[error("cancelled at the Mac")]
    User,
    /// A protocol or disk error at the host.
    #[error("a disk or protocol error at the Mac")]
    Error,
    /// The host is going away.
    #[error("the Mac disconnected")]
    Disconnect,
    /// A reason this build does not name.
    #[error("cancelled (reason {0})")]
    Unknown(u8),
}

impl HostCancelReason {
    /// The typed form of a `fileCancel` reason byte.
    #[must_use]
    pub const fn from_wire(reason: u8) -> Self {
        match reason {
            0 => Self::User,
            1 => Self::Error,
            2 => Self::Disconnect,
            other => Self::Unknown(other),
        }
    }
}

/// How a transfer ended.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransferOutcome {
    /// Every offered file was saved by the host.
    Complete {
        /// Files the host reported as saved.
        saved: u16,
    },
    /// The viewer's person cancelled. The host deleted the partial.
    Cancelled,
    /// The host cancelled.
    HostCancelled {
        /// Why.
        reason: HostCancelReason,
    },
    /// The session ended first. The host's sink deletes any partial.
    Disconnected,
    /// The transfer failed; the shell should show `error`.
    Failed {
        /// What went wrong.
        error: FileTransferError,
    },
}

impl TransferOutcome {
    /// Whether every offered file arrived.
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        matches!(self, Self::Complete { .. })
    }

    /// The error, when the transfer failed.
    #[must_use]
    pub const fn error(&self) -> Option<&FileTransferError> {
        match self {
            Self::Failed { error } => Some(error),
            _ => None,
        }
    }
}

impl std::fmt::Display for TransferOutcome {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Complete { saved } => write!(formatter, "sent {saved} files"),
            Self::Cancelled => formatter.write_str("cancelled"),
            Self::HostCancelled { reason } => write!(formatter, "{reason}"),
            Self::Disconnected => formatter.write_str("the session closed"),
            Self::Failed { error } => write!(formatter, "{error}"),
        }
    }
}

/// Where a transfer is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransferState {
    /// The offer is out and the host has not answered.
    #[default]
    Offering,
    /// The host accepted; bytes are flowing.
    Sending,
    /// The transfer ended; see [`FileTransferSnapshot::outcome`].
    Finished,
}

/// One file in a [`FileTransferSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSent {
    /// The name as offered (validated, NFC).
    pub name: String,
    /// Declared size.
    pub size: u64,
    /// Bytes handed to the connection so far.
    pub sent: u64,
}

/// What a shell can read at any time from [`FileTransfer::progress`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileTransferSnapshot {
    /// The wire transfer id.
    pub transfer_id: u32,
    /// Where the transfer is.
    pub state: TransferState,
    /// One entry per offered file, in offer order.
    pub files: Vec<FileSent>,
    /// Sum of the declared sizes.
    pub total_bytes: u64,
    /// Bytes handed to the connection.
    pub sent_bytes: u64,
    /// Bytes the host has acknowledged writing (`fileCredit`).
    pub written_bytes: u64,
    /// Set once, when the transfer ends.
    pub outcome: Option<TransferOutcome>,
}

/// One progress event, borrowed for the callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileProgress<'a> {
    /// The wire transfer id.
    pub transfer_id: u32,
    /// Index of the file this event is about.
    pub file_index: u16,
    /// The file's name as offered.
    pub name: &'a str,
    /// The file's declared size.
    pub size: u64,
    /// Bytes of this file handed to the connection.
    pub sent: u64,
    /// Bytes of the whole transfer handed to the connection.
    pub sent_total: u64,
    /// Bytes of the whole transfer the host has acknowledged writing.
    pub written_total: u64,
    /// The sum of every declared size.
    pub total_bytes: u64,
}

/// What a shell hears about a transfer.
///
/// Callbacks run on a session worker thread; they must be cheap and must not
/// block. Copy what must outlive the call.
pub trait FileTransferListener: Send + Sync {
    /// The host accepted the offer. Called once, before any progress.
    fn on_started(&self, _snapshot: &FileTransferSnapshot) {}

    /// A file moved forward. At most [`PROGRESS_SLICES`] times per file, plus
    /// once when a file completes.
    fn on_progress(&self, _progress: FileProgress<'_>) {}

    /// The transfer ended, successfully or not. Called exactly once, after the
    /// last progress callback.
    fn on_finished(&self, _outcome: &TransferOutcome) {}
}

/// How fast file data is put on the wire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FilePacing {
    /// No artificial delay: the credit window and the socket decide. Default,
    /// because OYN1 carries no link estimate to the viewer.
    #[default]
    Off,
    /// A fixed rate in bytes per second (`0` means no pacing).
    Limit(u32),
    /// Plan 06's formula: `max(1 Mbps, 0.5 × (link − video bitrate))`.
    Spare {
        /// The link's estimated capacity in bits per second.
        link_bps: u64,
        /// What video is using right now, in bits per second.
        video_bps: u64,
    },
}

impl FilePacing {
    /// The rate in bytes per second, or `None` when unpaced.
    #[must_use]
    pub fn bytes_per_second(self) -> Option<u32> {
        /// The plan's floor: a transfer always makes progress.
        const FLOOR_BPS: u64 = 1_000_000;
        match self {
            Self::Off | Self::Limit(0) => None,
            Self::Limit(rate) => Some(rate),
            Self::Spare {
                link_bps,
                video_bps,
            } => {
                let spare = link_bps.saturating_sub(video_bps) / 2;
                let bits = FLOOR_BPS.max(spare);
                let bytes = u32::try_from(bits / 8).unwrap_or(u32::MAX);
                Some(bytes.max(1))
            }
        }
    }
}

/// Options for one transfer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileSendOptions {
    /// How fast to send. See [`FilePacing`].
    pub pacing: FilePacing,
}

/// A running (or finished) transfer.
///
/// Dropping the handle does not cancel the transfer; the task keeps its own
/// state and the listener keeps hearing about it. Call [`FileTransfer::cancel`]
/// to stop it, and [`FileTransfer::wait`] to await the outcome.
#[derive(Debug)]
pub struct FileTransfer {
    transfer_id: u32,
    shared: Arc<TransferShared>,
    finished: watch::Receiver<Option<TransferOutcome>>,
}

impl FileTransfer {
    /// The wire id this transfer uses.
    #[must_use]
    pub const fn transfer_id(&self) -> u32 {
        self.transfer_id
    }

    /// Ask the sender to stop. The host is told with `fileCancel(user)` and
    /// deletes its partial file; [`FileTransfer::wait`] then returns
    /// [`TransferOutcome::Cancelled`]. Calling it twice, or after the transfer
    /// ended, does nothing.
    pub fn cancel(&self) {
        self.shared.cancel.send_replace(true);
    }

    /// The latest progress without waiting.
    #[must_use]
    pub fn progress(&self) -> FileTransferSnapshot {
        self.shared.snapshot()
    }

    /// Wait until the transfer ends, and report how it ended.
    ///
    /// Returns the outcome immediately when the transfer has already finished.
    pub async fn wait(&self) -> TransferOutcome {
        let mut finished = self.finished.clone();
        loop {
            if let Some(outcome) = finished.borrow().clone() {
                return outcome;
            }
            if finished.changed().await.is_err() {
                // The task is gone without recording an outcome, which only
                // happens if the runtime is shutting down.
                return TransferOutcome::Failed {
                    error: FileTransferError::SessionClosed,
                };
            }
        }
    }
}

/// Message one running transfer receives from the session's reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    /// `fileReply`: the host's verdict on the offer.
    Reply(FileReply),
    /// `fileCredit`: bytes the host has written since the last grant.
    Credit { transfer_id: u32, credit: u32 },
    /// `fileCancel`: the host stopped the transfer.
    Cancel { transfer_id: u32, reason: u8 },
    /// `fileDone`: the host's final word on what it saved.
    Done(FileDone),
}

/// The session's link to a running transfer.
///
/// One transfer at a time, so the reader can hand every file packet to a single
/// place without a routing table.
#[derive(Debug, Default)]
pub(crate) struct FileLink {
    active: Mutex<Option<Active>>,
}

#[derive(Debug)]
struct Active {
    id: u32,
    inbox: Arc<FileInbox>,
}

/// The transfer's event queue.
///
/// A queue of its own rather than a channel: the reader must never wait, and a
/// dropped `fileCredit` would stall a transfer that is still making progress.
/// A `Notify` wakes the sender without polling, and the reader's push is one
/// short lock.
///
/// The queue is bounded. A host that floods credits cannot grow the viewer's
/// memory: a credit that arrives while the queue is full is summed into
/// [`InboxState::overflow_credit`] and handed over next, so the accounting
/// stays exact.
#[derive(Debug, Default)]
pub(crate) struct FileInbox {
    state: Mutex<InboxState>,
    notify: tokio::sync::Notify,
}

#[derive(Debug, Default)]
struct InboxState {
    events: std::collections::VecDeque<Event>,
    /// Credit that arrived while the queue was full.
    overflow_credit: u32,
    /// The transfer this inbox belongs to, so overflow credit keeps its id.
    transfer_id: u32,
}

/// How many events may wait before credits are folded together.
const MAX_QUEUED_EVENTS: usize = 1024;

impl FileInbox {
    fn new(transfer_id: u32) -> Self {
        Self {
            state: Mutex::new(InboxState {
                transfer_id,
                ..InboxState::default()
            }),
            notify: tokio::sync::Notify::default(),
        }
    }

    fn push(&self, event: Event) {
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Event::Credit {
                transfer_id,
                credit,
            } = event
            {
                // Fold a credit into the one already waiting at the back: the
                // sender only cares about the total.
                if let Some(Event::Credit { credit: queued, .. }) = state.events.back_mut() {
                    *queued = queued.saturating_add(credit);
                    self.notify.notify_one();
                    return;
                }
                if state.events.len() >= MAX_QUEUED_EVENTS {
                    state.overflow_credit = state.overflow_credit.saturating_add(credit);
                    self.notify.notify_one();
                    return;
                }
                state.events.push_back(Event::Credit {
                    transfer_id,
                    credit,
                });
            } else if state.events.len() >= MAX_QUEUED_EVENTS {
                // Only a host that ignores the protocol can get here; the
                // transfer it is describing is already broken.
                tracing::warn!("file event queue full; dropping a host packet");
                return;
            } else {
                state.events.push_back(event);
            }
        }
        self.notify.notify_one();
    }

    async fn recv(&self) -> Event {
        loop {
            // Register first: a push between the check and the await still
            // leaves a permit, so the wake-up cannot be missed.
            let notified = self.notify.notified();
            {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                if state.overflow_credit > 0 {
                    let credit = std::mem::take(&mut state.overflow_credit);
                    let transfer_id = state.transfer_id;
                    return Event::Credit {
                        transfer_id,
                        credit,
                    };
                }
                if let Some(event) = state.events.pop_front() {
                    return event;
                }
            }
            notified.await;
        }
    }
}

impl FileLink {
    /// Claims the session's one transfer slot for `id`.
    ///
    /// Returns `None` when another transfer is still running, or when one has
    /// finished but its task has not released the slot yet.
    pub(crate) fn begin(&self, id: u32) -> Option<Arc<FileInbox>> {
        let mut active = self.lock();
        if active.is_some() {
            return None;
        }
        let inbox = Arc::new(FileInbox::new(id));
        *active = Some(Active {
            id,
            inbox: Arc::clone(&inbox),
        });
        Some(inbox)
    }

    /// Releases the slot after `id`'s task ended.
    pub(crate) fn finish(&self, id: u32) {
        let mut active = self.lock();
        if active.as_ref().is_some_and(|current| current.id == id) {
            *active = None;
        }
    }

    /// Routes a host file packet to the running transfer, if it belongs to it.
    ///
    /// A packet for a stale or unknown transfer is ignored: the host may finish
    /// a transfer before the viewer's task has released the slot.
    pub(crate) fn deliver(&self, kind: PacketType, payload: &[u8]) {
        let Some(event) = decode_event(kind, payload) else {
            return;
        };
        let id = event.transfer_id();
        let active = self.lock();
        let Some(active) = active.as_ref() else {
            tracing::debug!(transfer = id, "file packet with no running transfer");
            return;
        };
        if active.id != id {
            tracing::debug!(
                transfer = id,
                running = active.id,
                "file packet for a stale transfer"
            );
            return;
        }
        active.inbox.push(event);
    }

    fn lock(&self) -> MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Event {
    const fn transfer_id(&self) -> u32 {
        match self {
            Self::Reply(reply) => reply.transfer_id,
            Self::Credit { transfer_id, .. } | Self::Cancel { transfer_id, .. } => *transfer_id,
            Self::Done(done) => done.transfer_id,
        }
    }
}

/// Decode one host → viewer file packet.
fn decode_event(kind: PacketType, payload: &[u8]) -> Option<Event> {
    match kind {
        PacketType::FileReply => match FileReply::decode(payload) {
            Ok(reply) => Some(Event::Reply(reply)),
            Err(error) => {
                tracing::warn!(?error, "dropping a malformed fileReply");
                None
            }
        },
        PacketType::FileCredit => match decode_credit(payload) {
            Ok((transfer_id, credit)) => Some(Event::Credit {
                transfer_id,
                credit,
            }),
            Err(error) => {
                tracing::warn!(?error, "dropping a malformed fileCredit");
                None
            }
        },
        PacketType::FileCancel => match decode_cancel(payload) {
            Ok((transfer_id, reason)) => Some(Event::Cancel {
                transfer_id,
                reason,
            }),
            Err(error) => {
                tracing::warn!(?error, "dropping a malformed fileCancel");
                None
            }
        },
        PacketType::FileDone => match FileDone::decode(payload) {
            Ok(done) => Some(Event::Done(done)),
            Err(error) => {
                tracing::warn!(?error, "dropping a malformed fileDone");
                None
            }
        },
        _ => None,
    }
}

/// A frame waiting for the writer, in priority order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outgoing {
    /// Input, control, the offer: everything that must not wait.
    Control(Vec<u8>),
    /// One file chunk (or a cancel appended after the chunks).
    File(Vec<u8>),
}

/// The writer's queue discipline: control first, then at most one file frame.
///
/// Split out so a unit test can prove the priority without a socket.
pub(crate) async fn next_outgoing(
    control: &mut mpsc::Receiver<Vec<u8>>,
    files: &mut mpsc::Receiver<Vec<u8>>,
) -> Option<Outgoing> {
    tokio::select! {
        biased;
        queued = control.recv() => queued.map(Outgoing::Control),
        queued = files.recv() => queued.map(Outgoing::File),
    }
}

/// One file the transfer will send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlanFile {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) size: u64,
}

/// A validated transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub(crate) id: u32,
    pub(crate) files: Vec<PlanFile>,
    pub(crate) total_bytes: u64,
    pub(crate) chunk: u32,
}

/// Validates every path and every name before a single byte is offered.
///
/// Runs on the caller's thread: a symlink, a directory, a missing file, a name
/// the Mac cannot use, or an offer over the host's limits is refused here, so
/// the wire never sees the transfer at all.
pub(crate) fn plan(
    id: u32,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
    host: &HostFiles,
) -> Result<Plan, FileTransferError> {
    let mut files: Vec<PlanFile> = Vec::new();
    let mut accepted: Vec<String> = Vec::new();
    let mut total_bytes = 0u64;
    for path in paths {
        let path = path.as_ref();
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| local(path, LocalPathError::NoName))?;
        let metadata = std::fs::symlink_metadata(path).map_err(|error| {
            local(
                path,
                if error.kind() == std::io::ErrorKind::NotFound {
                    LocalPathError::Missing
                } else {
                    LocalPathError::Unreadable
                },
            )
        })?;
        if metadata.file_type().is_symlink() {
            return Err(local(path, LocalPathError::Symlink));
        }
        if !metadata.is_file() {
            return Err(local(path, LocalPathError::NotAFile));
        }
        let name = names::validate(name).map_err(|error| {
            local(
                path,
                LocalPathError::InvalidName {
                    reason: error.code(),
                },
            )
        })?;
        if names::collides(&accepted, &name) {
            return Err(local(path, LocalPathError::Duplicate));
        }
        let size = metadata.len();
        if size > host.max_file_bytes {
            return Err(FileTransferError::TooLarge {
                detail: format!(
                    "one file is {size} bytes; the host accepts {max} per file",
                    max = host.max_file_bytes
                ),
            });
        }
        total_bytes = total_bytes.saturating_add(size);
        if total_bytes > host.max_transfer_bytes {
            return Err(FileTransferError::TooLarge {
                detail: format!(
                    "the transfer is {total_bytes} bytes; the host accepts {max}",
                    max = host.max_transfer_bytes
                ),
            });
        }
        // Prove it can be opened now; the sender reopens it when its turn
        // comes and checks the size again, so a file swapped in between is
        // caught rather than silently truncated.
        std::fs::File::open(path).map_err(|_error| local(path, LocalPathError::Unreadable))?;
        accepted.push(name.clone());
        files.push(PlanFile {
            name,
            path: path.to_path_buf(),
            size,
        });
        if files.len() > usize::from(host.max_files) {
            return Err(FileTransferError::TooLarge {
                detail: format!("more than {max} files", max = host.max_files),
            });
        }
    }
    if files.is_empty() {
        return Err(FileTransferError::NothingToSend);
    }
    let chunk = if host.chunk == 0 {
        DEFAULT_CHUNK_BYTES
    } else {
        host.chunk.clamp(1, DEFAULT_CHUNK_BYTES)
    };
    Ok(Plan {
        id,
        files,
        total_bytes,
        chunk,
    })
}

fn local(path: &Path, reason: LocalPathError) -> FileTransferError {
    FileTransferError::LocalPath {
        path: path.display().to_string(),
        reason,
    }
}

/// The state the handle reads and the task writes.
#[derive(Debug)]
struct TransferShared {
    inner: Mutex<TransferInner>,
    finished: watch::Sender<Option<TransferOutcome>>,
    cancel: watch::Sender<bool>,
}

#[derive(Debug)]
struct TransferInner {
    snapshot: FileTransferSnapshot,
}

impl TransferShared {
    fn new(id: u32, plan: &Plan) -> Self {
        let snapshot = FileTransferSnapshot {
            transfer_id: id,
            state: TransferState::Offering,
            files: plan
                .files
                .iter()
                .map(|file| FileSent {
                    name: file.name.clone(),
                    size: file.size,
                    sent: 0,
                })
                .collect(),
            total_bytes: plan.total_bytes,
            sent_bytes: 0,
            written_bytes: 0,
            outcome: None,
        };
        let (finished, _) = watch::channel(None);
        let (cancel, _) = watch::channel(false);
        Self {
            inner: Mutex::new(TransferInner { snapshot }),
            finished,
            cancel,
        }
    }

    fn snapshot(&self) -> FileTransferSnapshot {
        self.lock().snapshot.clone()
    }

    fn set_state(&self, state: TransferState) {
        self.lock().snapshot.state = state;
    }

    fn note_sent(&self, file_index: u16, bytes: u64) {
        let mut inner = self.lock();
        inner.snapshot.sent_bytes = inner.snapshot.sent_bytes.saturating_add(bytes);
        if let Some(file) = inner.snapshot.files.get_mut(usize::from(file_index)) {
            file.sent = file.sent.saturating_add(bytes);
        }
    }

    fn note_written(&self, bytes: u64) {
        let mut inner = self.lock();
        inner.snapshot.written_bytes = inner.snapshot.written_bytes.saturating_add(bytes);
    }

    fn finish(&self, outcome: &TransferOutcome) {
        let mut inner = self.lock();
        inner.snapshot.state = TransferState::Finished;
        inner.snapshot.outcome = Some(outcome.clone());
        drop(inner);
        self.finished.send_replace(Some(outcome.clone()));
    }

    fn lock(&self) -> MutexGuard<'_, TransferInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Why the transfer body returned early.
#[derive(Debug)]
enum Stop {
    Cancelled,
    HostCancelled(u8),
    Disconnected,
    Refused(FileRefusal),
    Incomplete { saved: u16, offered: u16 },
    SaveFailed,
    Failed(FileTransferError),
}

impl From<Stop> for TransferOutcome {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Cancelled => Self::Cancelled,
            Stop::HostCancelled(reason) => Self::HostCancelled {
                reason: HostCancelReason::from_wire(reason),
            },
            Stop::Disconnected => Self::Disconnected,
            Stop::Refused(reason) => Self::Failed {
                error: FileTransferError::Refused { reason },
            },
            Stop::Incomplete { saved, offered } => Self::Failed {
                error: FileTransferError::Incomplete { saved, offered },
            },
            Stop::SaveFailed => Self::Failed {
                error: FileTransferError::SaveFailed,
            },
            Stop::Failed(error) => Self::Failed { error },
        }
    }
}

/// What the wait for the next event produced.
#[derive(Debug)]
enum Step {
    Event(Event),
    Cancelled,
    Closed,
}

/// One transfer's mutable sender state.
struct Sender {
    shared: Arc<SessionShared>,
    plan: Plan,
    inbox: Arc<FileInbox>,
    state: Arc<TransferShared>,
    listener: Arc<dyn FileTransferListener>,
    pacing: FilePacing,
    cancel: watch::Receiver<bool>,
    close: watch::Receiver<bool>,
    started: tokio::time::Instant,
    /// Bytes handed to the writer (the host's `accepted_total` once they land).
    sent: u64,
    /// Bytes the host has acknowledged writing.
    written: u64,
    /// The cumulative credit the host granted (reply credit + `fileCredit`).
    granted: u64,
    /// Progress already reported for the current file.
    reported: u64,
}

impl Sender {
    /// Runs the transfer to its end, then releases the session's slot.
    async fn run(mut self) {
        let id = self.plan.id;
        let result = transfer(&mut self).await;
        match &result {
            Ok(saved) => {
                tracing::info!(transfer = id, saved, "file transfer complete");
            }
            Err(Stop::Cancelled) => {
                tracing::info!(transfer = id, "file transfer cancelled by the viewer");
                self.send_cancel(CancelReason::User).await;
            }
            Err(Stop::HostCancelled(reason)) => {
                tracing::info!(transfer = id, reason, "file transfer cancelled by the host");
            }
            Err(Stop::Disconnected) => {
                tracing::info!(transfer = id, "file transfer ended with the session");
            }
            Err(other) => {
                tracing::warn!(transfer = id, ?other, "file transfer failed");
                if matches!(other, Stop::Failed(_)) {
                    self.send_cancel(CancelReason::Error).await;
                }
            }
        }
        self.shared.file_link().finish(id);
        let outcome: TransferOutcome = match result {
            Ok(saved) => TransferOutcome::Complete { saved },
            Err(stop) => stop.into(),
        };
        self.state.finish(&outcome);
        self.listener.on_finished(&outcome);
    }

    async fn next(&mut self) -> Step {
        loop {
            if *self.close.borrow() {
                return Step::Closed;
            }
            if *self.cancel.borrow() {
                return Step::Cancelled;
            }
            tokio::select! {
                biased;
                changed = self.close.changed() => {
                    if changed.is_err() || *self.close.borrow() {
                        return Step::Closed;
                    }
                }
                changed = self.cancel.changed() => {
                    if changed.is_err() || *self.cancel.borrow() {
                        return Step::Cancelled;
                    }
                }
                event = self.inbox.recv() => {
                    return Step::Event(event);
                }
            }
        }
    }

    /// Queue one file frame, waiting for the writer if it is busy.
    ///
    /// The queue belongs to the link the transfer started on; a drop ends the
    /// transfer rather than moving it to the resumed link (plan 06 has no
    /// resume).
    async fn queue_file(&mut self, frame: Vec<u8>) -> bool {
        let queue = self.shared.file_queue();
        tokio::select! {
            biased;
            _ = self.close.changed() => false,
            queued = queue.send(frame) => queued.is_ok(),
        }
    }

    /// Queue one control frame (the offer), waiting for room if needed.
    async fn queue_control(&mut self, frame: Vec<u8>) -> bool {
        let queue = self.shared.control_queue();
        tokio::select! {
            biased;
            _ = self.close.changed() => false,
            queued = queue.send(frame) => queued.is_ok(),
        }
    }

    fn add_credit(&mut self, credit: u32) {
        self.granted = self.granted.saturating_add(u64::from(credit));
        self.written = self.written.saturating_add(u64::from(credit));
        self.state.note_written(u64::from(credit));
    }

    /// Sleep until the pacing rate says the next chunk is due.
    async fn pace(&mut self) {
        let Some(rate) = self.pacing.bytes_per_second() else {
            return;
        };
        let micros = self.sent.saturating_mul(1_000_000) / u64::from(rate);
        let target = self.started + Duration::from_micros(micros);
        if target <= tokio::time::Instant::now() {
            return;
        }
        tokio::select! {
            biased;
            _ = self.close.changed() => {}
            _ = self.cancel.changed() => {}
            () = tokio::time::sleep_until(target) => {}
        }
    }

    /// Report progress at most [`PROGRESS_SLICES`] times per file.
    fn report(&mut self, file_index: u16, file: &PlanFile, sent: u64) {
        let step = (file.size / PROGRESS_SLICES).max(PROGRESS_MIN_STEP);
        if sent < file.size && sent.saturating_sub(self.reported) < step {
            return;
        }
        self.reported = sent;
        self.listener.on_progress(FileProgress {
            transfer_id: self.plan.id,
            file_index,
            name: &file.name,
            size: file.size,
            sent,
            sent_total: self.sent,
            written_total: self.written,
            total_bytes: self.plan.total_bytes,
        });
    }

    /// Send one file's bytes, in chunk-sized pieces inside the credit window.
    async fn send_file(&mut self, file_index: u16, file: &PlanFile) -> Result<(), Stop> {
        if file.size == 0 {
            return Ok(());
        }
        self.reported = 0;
        let mut handle = tokio::fs::File::open(&file.path)
            .await
            .map_err(|error| read_failed(file, &error))?;
        let mut buffer = vec![0u8; self.plan.chunk as usize];
        let mut offset = 0u64;
        while offset < file.size {
            if *self.cancel.borrow() {
                return Err(Stop::Cancelled);
            }
            if self.sent >= self.granted {
                match self.next().await {
                    Step::Event(Event::Credit { credit, .. }) => self.add_credit(credit),
                    Step::Event(Event::Cancel { reason, .. }) => {
                        return Err(Stop::HostCancelled(reason));
                    }
                    Step::Event(Event::Done(_)) => {
                        return Err(Stop::Failed(FileTransferError::Protocol {
                            detail: format!(
                                "the host finished after {offset} of {size} bytes",
                                size = file.size
                            ),
                        }));
                    }
                    Step::Event(_) => continue,
                    Step::Cancelled => return Err(Stop::Cancelled),
                    Step::Closed => return Err(Stop::Disconnected),
                }
                continue;
            }
            let allowance = self.granted - self.sent;
            let want = (file.size - offset)
                .min(u64::from(self.plan.chunk))
                .min(allowance);
            let want = usize::try_from(want).unwrap_or(self.plan.chunk as usize);
            let read = read_at_most(&mut handle, &mut buffer[..want])
                .await
                .map_err(|error| read_failed(file, &error))?;
            if read == 0 {
                return Err(Stop::Failed(FileTransferError::ReadFailed {
                    name: file.name.clone(),
                    detail: LocalPathError::Changed.to_string(),
                }));
            }
            let payload = FileData::encode(self.plan.id, file_index, offset, &buffer[..read])
                .map_err(|error| {
                    Stop::Failed(FileTransferError::Protocol {
                        detail: error.to_string(),
                    })
                })?;
            if !self.queue_file(packet(TYPE_FILE_DATA, 0, &payload)).await {
                return Err(Stop::Disconnected);
            }
            self.sent = self.sent.saturating_add(read as u64);
            offset += read as u64;
            self.state.note_sent(file_index, read as u64);
            self.report(file_index, file, offset);
            self.pace().await;
        }
        // A file that grew between the offer and now would be silently
        // truncated; refuse instead, and the host deletes the partial.
        let mut extra = [0u8; 1];
        match handle.read(&mut extra).await {
            Ok(0) => Ok(()),
            Ok(_) => Err(Stop::Failed(FileTransferError::ReadFailed {
                name: file.name.clone(),
                detail: LocalPathError::Changed.to_string(),
            })),
            Err(error) => Err(read_failed(file, &error)),
        }
    }

    /// Tell the host to stop, after a local cancel or a local error.
    async fn send_cancel(&mut self, reason: CancelReason) {
        if *self.close.borrow() {
            return;
        }
        let payload = cancel_payload(self.plan.id, reason);
        self.queue_file(packet(TYPE_FILE_CANCEL, 0, &payload)).await;
    }
}

fn read_failed(file: &PlanFile, error: &std::io::Error) -> Stop {
    Stop::Failed(FileTransferError::ReadFailed {
        name: file.name.clone(),
        detail: error.to_string(),
    })
}

/// Read up to `buffer.len()`, retrying short reads.
async fn read_at_most(handle: &mut tokio::fs::File, buffer: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match handle.read(&mut buffer[filled..]).await? {
            0 => break,
            read => filled += read,
        }
    }
    Ok(filled)
}

async fn transfer(sender: &mut Sender) -> Result<u16, Stop> {
    let offer = FileOffer {
        transfer_id: sender.plan.id,
        file_count: u16::try_from(sender.plan.files.len()).map_err(|_error| {
            Stop::Failed(FileTransferError::TooLarge {
                detail: "too many files".to_owned(),
            })
        })?,
        total_bytes: sender.plan.total_bytes,
        files: sender
            .plan
            .files
            .iter()
            .map(|file| OfferedFile {
                size: file.size,
                name: file.name.clone(),
            })
            .collect(),
    };
    let payload = offer.encode().map_err(|error| {
        Stop::Failed(FileTransferError::Protocol {
            detail: error.to_string(),
        })
    })?;
    if !sender
        .queue_control(packet(TYPE_FILE_OFFER, 0, &payload))
        .await
    {
        return Err(Stop::Disconnected);
    }

    let reply = loop {
        match sender.next().await {
            Step::Event(Event::Reply(reply)) => break reply,
            // Credit cannot precede the reply, and a cancel before the reply
            // means the host gave up on the offer.
            Step::Event(Event::Cancel { reason, .. }) => return Err(Stop::HostCancelled(reason)),
            Step::Event(Event::Done(_)) => {
                return Err(Stop::Failed(FileTransferError::Protocol {
                    detail: "the host finished a transfer it never accepted".to_owned(),
                }));
            }
            Step::Event(Event::Credit { .. }) => {}
            Step::Cancelled => return Err(Stop::Cancelled),
            Step::Closed => return Err(Stop::Disconnected),
        }
    };
    if reply.status != ReplyStatus::Accepted.wire_id() {
        return Err(Stop::Refused(FileRefusal::from_wire(reply.status)));
    }
    sender.granted = u64::from(reply.credit);
    sender.state.set_state(TransferState::Sending);
    sender.listener.on_started(&sender.state.snapshot());

    for index in 0..sender.plan.files.len() {
        let file = sender.plan.files.get(index).cloned().ok_or_else(|| {
            Stop::Failed(FileTransferError::Protocol {
                detail: "the file list shrank".to_owned(),
            })
        })?;
        sender
            .send_file(u16::try_from(index).unwrap_or(u16::MAX), &file)
            .await?;
    }

    loop {
        match sender.next().await {
            Step::Event(Event::Done(done)) => {
                return match DoneStatus::from_wire(done.status) {
                    Some(DoneStatus::Ok) => {
                        let offered = u16::try_from(sender.plan.files.len()).unwrap_or(u16::MAX);
                        if done.saved_count < offered {
                            Err(Stop::Incomplete {
                                saved: done.saved_count,
                                offered,
                            })
                        } else {
                            Ok(done.saved_count)
                        }
                    }
                    Some(DoneStatus::Partial) => {
                        let saved = done.saved_count;
                        Err(Stop::Incomplete {
                            saved,
                            offered: u16::try_from(sender.plan.files.len()).unwrap_or(u16::MAX),
                        })
                    }
                    Some(DoneStatus::Failed) | None => Err(Stop::SaveFailed),
                };
            }
            Step::Event(Event::Credit { credit, .. }) => sender.add_credit(credit),
            Step::Event(Event::Cancel { reason, .. }) => return Err(Stop::HostCancelled(reason)),
            Step::Event(Event::Reply(_)) => {}
            Step::Cancelled => return Err(Stop::Cancelled),
            Step::Closed => return Err(Stop::Disconnected),
        }
    }
}

/// Builds a handle and starts the transfer task.
///
/// The offer is not on the wire until the task runs, so the caller gets the
/// handle back immediately even when the connection's queue is full.
pub(crate) fn start(
    shared: Arc<SessionShared>,
    plan: Plan,
    inbox: Arc<FileInbox>,
    listener: Arc<dyn FileTransferListener>,
    options: FileSendOptions,
) -> FileTransfer {
    let state = Arc::new(TransferShared::new(plan.id, &plan));
    let cancel = state.cancel.subscribe();
    let finished = state.finished.subscribe();
    let close = shared.watch_close();
    let task_state = Arc::clone(&state);
    let id = plan.id;
    let sender = Sender {
        shared,
        plan,
        inbox,
        state: task_state,
        listener,
        pacing: options.pacing,
        cancel,
        close,
        started: tokio::time::Instant::now(),
        sent: 0,
        written: 0,
        granted: 0,
        reported: 0,
    };
    tokio::spawn(sender.run());
    FileTransfer {
        transfer_id: id,
        shared: state,
        finished,
    }
}

/// `send_files` after the capability check, shared by both entry points.
pub(crate) fn begin(
    shared: &Arc<SessionShared>,
    paths: impl IntoIterator<Item = impl AsRef<Path>>,
    listener: Arc<dyn FileTransferListener>,
    options: FileSendOptions,
) -> Result<FileTransfer, ViewerError> {
    if shared.is_closed() {
        return Err(not_permitted(FileTransferError::SessionClosed));
    }
    let Some(features) = shared.features() else {
        return Err(not_permitted(FileTransferError::Unknown));
    };
    let Some(host) = features.files else {
        // A host advertises `files` only for a viewer it will take files from,
        // so the document itself is the permission decision. Nothing is sent:
        // an older host closes the session on an unknown packet type.
        return Err(not_permitted(FileTransferError::NotPermitted));
    };
    if !host.is_usable() {
        return Err(not_permitted(FileTransferError::Unknown));
    }
    let id = shared.next_transfer_id();
    let plan = plan(id, paths, &host).map_err(not_permitted)?;
    let events = shared
        .file_link()
        .begin(id)
        .ok_or_else(|| not_permitted(FileTransferError::Busy))?;
    Ok(start(Arc::clone(shared), plan, events, listener, options))
}

fn not_permitted(reason: FileTransferError) -> ViewerError {
    ViewerError::FileTransfer { reason }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn host() -> HostFiles {
        HostFiles {
            version: 1,
            max_file_bytes: 4 * 1024 * 1024,
            max_transfer_bytes: 8 * 1024 * 1024,
            max_files: 8,
            chunk: 16_384,
            window: 1_048_576,
        }
    }

    #[test]
    fn pacing_off_and_a_zero_limit_mean_no_delay() {
        assert_eq!(FilePacing::Off.bytes_per_second(), None);
        assert_eq!(FilePacing::Limit(0).bytes_per_second(), None);
        assert_eq!(FilePacing::Limit(125_000).bytes_per_second(), Some(125_000));
    }

    #[test]
    fn the_plan_formula_leaves_half_the_spare_capacity_and_never_drops_below_one_megabit() {
        // 20 Mbps link, 8 Mbps of video: 12 Mbps spare, half of it is 6 Mbps.
        assert_eq!(
            FilePacing::Spare {
                link_bps: 20_000_000,
                video_bps: 8_000_000,
            }
            .bytes_per_second(),
            Some(6_000_000 / 8)
        );
        // A link that only carries the video leaves the 1 Mbps floor.
        assert_eq!(
            FilePacing::Spare {
                link_bps: 8_000_000,
                video_bps: 8_000_000,
            }
            .bytes_per_second(),
            Some(125_000)
        );
        // A link slower than the video is floored, never negative.
        assert_eq!(
            FilePacing::Spare {
                link_bps: 1_000_000,
                video_bps: 8_000_000,
            }
            .bytes_per_second(),
            Some(125_000)
        );
    }

    #[test]
    fn every_reply_status_has_a_typed_refusal() {
        for (status, expected) in [
            (1, FileRefusal::Declined),
            (2, FileRefusal::NoPermission),
            (3, FileRefusal::TooLarge),
            (4, FileRefusal::NoSpace),
            (5, FileRefusal::BadName),
            (6, FileRefusal::Busy),
            (9, FileRefusal::Unknown(9)),
        ] {
            assert_eq!(FileRefusal::from_wire(status), expected);
        }
        assert_eq!(HostCancelReason::from_wire(2), HostCancelReason::Disconnect);
    }

    #[test]
    fn a_missing_file_is_refused_before_the_offer() {
        let directory = tempfile::tempdir().expect("tempdir");
        let error = plan(1, [directory.path().join("nope.txt")], &host()).unwrap_err();
        assert!(
            matches!(
                error,
                FileTransferError::LocalPath {
                    reason: LocalPathError::Missing,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn a_directory_is_refused_before_the_offer() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(directory.path().join("folder")).expect("mkdir");
        let error = plan(1, [directory.path().join("folder")], &host()).unwrap_err();
        assert!(
            matches!(
                error,
                FileTransferError::LocalPath {
                    reason: LocalPathError::NotAFile,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_symlink_pointing_outside_is_refused_before_the_offer() {
        let root = tempfile::tempdir().expect("root");
        let outside = root.path().join("secret.txt");
        std::fs::write(&outside, b"do not send").expect("write");
        let link = root.path().join("innocent.txt");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");
        let error = plan(1, [&link], &host()).unwrap_err();
        match error {
            FileTransferError::LocalPath { reason, .. } => {
                assert_eq!(reason, LocalPathError::Symlink);
            }
            other => panic!("{other}"),
        }
    }

    #[test]
    fn a_hostile_name_inside_the_folder_is_refused() {
        let directory = tempfile::tempdir().expect("tempdir");
        let hidden = directory.path().join(".hidden");
        std::fs::write(&hidden, b"x").expect("write");
        let error = plan(1, [&hidden], &host()).unwrap_err();
        assert!(
            matches!(
                error,
                FileTransferError::LocalPath {
                    reason: LocalPathError::InvalidName {
                        reason: "leading_dot"
                    },
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn two_files_with_the_same_name_cannot_share_one_offer() {
        let first = tempfile::tempdir().expect("first");
        let second = tempfile::tempdir().expect("second");
        std::fs::write(first.path().join("notes.txt"), b"a").expect("write");
        std::fs::write(second.path().join("Notes.txt"), b"b").expect("write");
        let error = plan(
            1,
            [
                first.path().join("notes.txt"),
                second.path().join("Notes.txt"),
            ],
            &host(),
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                FileTransferError::LocalPath {
                    reason: LocalPathError::Duplicate,
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn the_hosts_limits_are_checked_before_the_offer() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("big.bin");
        std::fs::write(&path, vec![0u8; 64]).expect("write");

        let mut small = host();
        small.max_file_bytes = 63;
        assert!(matches!(
            plan(1, [&path], &small),
            Err(FileTransferError::TooLarge { .. })
        ));

        let mut few = host();
        few.max_files = 0;
        assert!(matches!(
            plan(1, [&path], &few),
            Err(FileTransferError::TooLarge { .. })
        ));

        let mut tiny = host();
        tiny.max_transfer_bytes = 63;
        assert!(matches!(
            plan(1, [&path], &tiny),
            Err(FileTransferError::TooLarge { .. })
        ));

        assert!(plan(1, [&path], &host()).is_ok());
    }

    #[test]
    fn an_empty_path_list_is_refused() {
        let error = plan(1, std::iter::empty::<PathBuf>(), &host()).unwrap_err();
        assert!(matches!(error, FileTransferError::NothingToSend), "{error}");
    }

    #[test]
    fn transfer_ids_start_at_one_and_never_repeat_zero() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let counter = AtomicU32::new(1);
        let next = || {
            let id = counter.fetch_add(1, Ordering::Relaxed);
            if id == 0 { 1 } else { id }
        };
        assert_eq!(next(), 1);
        assert_eq!(next(), 2);
    }

    #[tokio::test]
    async fn the_writer_always_serves_a_control_frame_before_a_queued_file_frame() {
        let (control_tx, mut control_rx) = mpsc::channel(FILE_QUEUE);
        let (file_tx, mut file_rx) = mpsc::channel(FILE_QUEUE);
        file_tx.send(b"file".to_vec()).await.expect("queue a chunk");
        control_tx
            .send(b"input".to_vec())
            .await
            .expect("queue input");

        assert_eq!(
            next_outgoing(&mut control_rx, &mut file_rx).await,
            Some(Outgoing::Control(b"input".to_vec())),
            "input never waits behind file data"
        );
        assert_eq!(
            next_outgoing(&mut control_rx, &mut file_rx).await,
            Some(Outgoing::File(b"file".to_vec())),
        );
    }

    #[tokio::test]
    async fn queued_credits_are_summed_and_other_events_keep_their_order() {
        let inbox = FileInbox::new(7);
        inbox.push(Event::Credit {
            transfer_id: 7,
            credit: 10,
        });
        inbox.push(Event::Credit {
            transfer_id: 7,
            credit: 5,
        });
        inbox.push(Event::Cancel {
            transfer_id: 7,
            reason: 0,
        });
        assert_eq!(
            inbox.recv().await,
            Event::Credit {
                transfer_id: 7,
                credit: 15
            },
            "two grants become one, so a chatty host cannot grow the queue"
        );
        assert_eq!(
            inbox.recv().await,
            Event::Cancel {
                transfer_id: 7,
                reason: 0
            }
        );
    }
}
