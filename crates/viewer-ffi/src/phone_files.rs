//! Sending files from a phone (plan 06 section C, phone half).
//!
//! The phones' sessions are Swift and Kotlin, so the transfer rules cross here
//! as a sans-IO state machine: the shell reads file bytes and writes packets,
//! and [`oyna_protocol::files::FileSender`] decides what may be sent and when.

use std::sync::{Arc, Mutex};

use oyna_protocol::files::{
    CancelReason, ChunkRequest, FileSender, ReplyStatus, SendError, SendFile, SendLimits,
    SendPlanError, SenderEvent,
};
use oyna_viewer::HostFeatures;

use crate::lock;

/// The host's file limits, read from its capabilities document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PhoneFilesLimits {
    /// Largest single file in bytes.
    pub max_file_bytes: u64,
    /// Largest sum of all files.
    pub max_transfer_bytes: u64,
    /// Most files in one offer.
    pub max_files: u16,
    /// Largest data chunk.
    pub chunk: u32,
}

/// The `files` object of a capabilities payload, or `None` when this host does
/// not take files from this device (or speaks a version this build does not).
///
/// A shell shows "Send files" only when this is `Some`: a host that never
/// advertised files may be an older build that disconnects on unknown packets.
#[uniffi::export]
pub fn phone_files_limits(capabilities: Vec<u8>) -> Option<PhoneFilesLimits> {
    let files = HostFeatures::parse(&capabilities)?.files?;
    files.is_usable().then_some(PhoneFilesLimits {
        max_file_bytes: files.max_file_bytes,
        max_transfer_bytes: files.max_transfer_bytes,
        max_files: files.max_files,
        chunk: files.chunk,
    })
}

/// One picked file.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PickedFile {
    /// Its display name.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
}

/// Why the picked files cannot be offered, in words a shell can show.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum PhoneFilesError {
    /// Nothing was picked.
    #[error("no files were picked")]
    NothingPicked,
    /// More files than the host takes at once.
    #[error("too many files at once")]
    TooManyFiles {
        /// The host's limit.
        max: u16,
    },
    /// One file is larger than the host takes.
    #[error("a file is too large")]
    FileTooLarge {
        /// Index in the picked list.
        index: u32,
    },
    /// The files together are larger than the host takes.
    #[error("the files are too large together")]
    TooLargeTogether,
    /// A name the host cannot use, such as one starting with a dot.
    #[error("a file name cannot be used")]
    BadName {
        /// Index in the picked list.
        index: u32,
    },
    /// The chunk was not the one asked for; a shell bug, not the person's.
    #[error("the chunk was out of order")]
    OutOfOrder,
}

/// What a host packet meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PhoneFilesEvent {
    /// The host took the offer.
    Accepted,
    /// The host said no.
    Refused {
        /// Why, in one word.
        reason: PhoneFilesRefusal,
    },
    /// More room to send.
    Credit,
    /// The host stopped the transfer.
    HostCancelled,
    /// The host saved the files.
    Done {
        /// Whether every file was saved.
        complete: bool,
        /// How many were saved.
        saved: u16,
    },
    /// An unreadable packet; the shell sends [`PhoneFileSender::cancel_packet`]
    /// with `error = true`.
    Malformed,
    /// Not for this transfer.
    Ignored,
}

/// Why a host refused an offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PhoneFilesRefusal {
    /// The person at the host said no.
    Declined,
    /// This device may not send files there.
    NoPermission,
    /// Over a limit.
    TooLarge,
    /// The host's disk is too full.
    NoSpace,
    /// A name the host cannot use.
    BadName,
    /// Another transfer is running.
    Busy,
    /// A reason this build does not know.
    Other,
}

/// Where the next chunk comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct PhoneChunk {
    /// File index in the picked order.
    pub file_index: u16,
    /// Offset inside that file.
    pub offset: u64,
    /// Most bytes to read now.
    pub max_len: u32,
}

impl From<ChunkRequest> for PhoneChunk {
    fn from(request: ChunkRequest) -> Self {
        Self {
            file_index: request.file_index,
            offset: request.offset,
            max_len: request.max_len,
        }
    }
}

/// A transfer from this phone to the host it is connected to.
#[derive(Debug, uniffi::Object)]
pub struct PhoneFileSender {
    inner: Mutex<FileSender>,
}

#[uniffi::export]
impl PhoneFileSender {
    /// Checks the picked files against the host's limits.
    ///
    /// # Errors
    ///
    /// A [`PhoneFilesError`] to show the person; nothing was sent.
    #[uniffi::constructor]
    pub fn new(
        transfer_id: u32,
        files: Vec<PickedFile>,
        limits: PhoneFilesLimits,
    ) -> Result<Arc<Self>, PhoneFilesError> {
        let picked: Vec<SendFile> = files
            .into_iter()
            .map(|file| SendFile {
                name: file.name,
                size: file.size,
            })
            .collect();
        let sender = FileSender::new(
            transfer_id,
            &picked,
            SendLimits {
                max_file_bytes: limits.max_file_bytes,
                max_transfer_bytes: limits.max_transfer_bytes,
                max_files: limits.max_files,
                chunk: limits.chunk,
            },
        )
        .map_err(plan_error)?;
        Ok(Arc::new(Self {
            inner: Mutex::new(sender),
        }))
    }

    /// The framed `fileOffer` to send first.
    pub fn offer_packet(&self) -> Vec<u8> {
        lock(&self.inner).offer_packet().unwrap_or_default()
    }

    /// Applies a host packet of type 21, 23, 24 or 25.
    pub fn on_packet(&self, kind: u8, payload: Vec<u8>) -> PhoneFilesEvent {
        match lock(&self.inner).on_packet(kind, &payload) {
            SenderEvent::Accepted => PhoneFilesEvent::Accepted,
            SenderEvent::Refused { status } => PhoneFilesEvent::Refused {
                reason: refusal(status),
            },
            SenderEvent::Credit => PhoneFilesEvent::Credit,
            SenderEvent::HostCancelled { .. } => PhoneFilesEvent::HostCancelled,
            SenderEvent::Done { status, saved } => PhoneFilesEvent::Done {
                complete: status == 0,
                saved,
            },
            SenderEvent::Malformed => PhoneFilesEvent::Malformed,
            SenderEvent::Ignored => PhoneFilesEvent::Ignored,
        }
    }

    /// The next chunk to read, or `None` while waiting.
    pub fn next_chunk(&self) -> Option<PhoneChunk> {
        lock(&self.inner).next_chunk().map(PhoneChunk::from)
    }

    /// Frames the bytes read for [`Self::next_chunk`].
    ///
    /// # Errors
    ///
    /// [`PhoneFilesError::OutOfOrder`] for a chunk that was not asked for.
    pub fn data_packet(
        &self,
        file_index: u16,
        offset: u64,
        bytes: Vec<u8>,
    ) -> Result<Vec<u8>, PhoneFilesError> {
        lock(&self.inner)
            .data_packet(file_index, offset, &bytes)
            .map_err(|error| match error {
                SendError::NotSending | SendError::OutOfOrder | SendError::Protocol(_) => {
                    PhoneFilesError::OutOfOrder
                }
            })
    }

    /// A `fileCancel`; `error` is true after a read failure or a bad packet.
    pub fn cancel_packet(&self, error: bool) -> Vec<u8> {
        lock(&self.inner).cancel_packet(if error {
            CancelReason::Error
        } else {
            CancelReason::User
        })
    }

    /// Bytes handed out so far.
    pub fn sent_bytes(&self) -> u64 {
        lock(&self.inner).sent_bytes()
    }

    /// Sum of every file's size.
    pub fn total_bytes(&self) -> u64 {
        lock(&self.inner).total_bytes()
    }

    /// Whether the transfer has ended.
    pub fn is_finished(&self) -> bool {
        lock(&self.inner).is_finished()
    }
}

fn plan_error(error: SendPlanError) -> PhoneFilesError {
    match error {
        SendPlanError::NothingToSend => PhoneFilesError::NothingPicked,
        SendPlanError::TooManyFiles { max } => PhoneFilesError::TooManyFiles { max },
        SendPlanError::FileTooLarge { index } => PhoneFilesError::FileTooLarge {
            index: u32::try_from(index).unwrap_or(u32::MAX),
        },
        SendPlanError::TransferTooLarge => PhoneFilesError::TooLargeTogether,
        SendPlanError::BadName { index, .. } => PhoneFilesError::BadName {
            index: u32::try_from(index).unwrap_or(u32::MAX),
        },
    }
}

pub(crate) fn refusal(status: u8) -> PhoneFilesRefusal {
    match ReplyStatus::from_wire(status) {
        Some(ReplyStatus::Declined) => PhoneFilesRefusal::Declined,
        Some(ReplyStatus::NoPermission) => PhoneFilesRefusal::NoPermission,
        Some(ReplyStatus::TooLarge) => PhoneFilesRefusal::TooLarge,
        Some(ReplyStatus::NoSpace) => PhoneFilesRefusal::NoSpace,
        Some(ReplyStatus::BadName) => PhoneFilesRefusal::BadName,
        Some(ReplyStatus::Busy) => PhoneFilesRefusal::Busy,
        Some(ReplyStatus::Accepted) | None => PhoneFilesRefusal::Other,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::files::FileReply;

    #[test]
    fn a_host_without_files_offers_no_send_button() {
        let caps = br#"{"version":1,"width":1920,"height":1080,"audio":false,"displays":[]}"#;
        assert_eq!(phone_files_limits(caps.to_vec()), None);
        assert_eq!(phone_files_limits(b"not json".to_vec()), None);
    }

    #[test]
    fn the_host_limits_come_from_its_capabilities() {
        let caps = br#"{"version":1,"width":1920,"height":1080,"audio":false,"displays":[],
            "files":{"version":1,"maxFileBytes":4294967296,"maxTransferBytes":17179869184,
            "maxFiles":256,"chunk":16384,"window":1048576}}"#;
        let limits = phone_files_limits(caps.to_vec()).unwrap();
        assert_eq!(limits.max_files, 256);
        assert_eq!(limits.chunk, 16_384);
    }

    #[test]
    fn a_refusal_reads_as_a_reason() {
        let limits = PhoneFilesLimits {
            max_file_bytes: 100,
            max_transfer_bytes: 100,
            max_files: 2,
            chunk: 10,
        };
        let sender = PhoneFileSender::new(
            3,
            vec![PickedFile {
                name: "a.txt".into(),
                size: 5,
            }],
            limits,
        )
        .unwrap();
        let reply = FileReply {
            transfer_id: 3,
            status: ReplyStatus::Declined.wire_id(),
            credit: 0,
        }
        .encode();
        assert_eq!(
            sender.on_packet(21, reply),
            PhoneFilesEvent::Refused {
                reason: PhoneFilesRefusal::Declined
            }
        );
        assert!(sender.is_finished());
    }

    #[test]
    fn a_hidden_file_name_is_refused_with_its_index() {
        let limits = PhoneFilesLimits {
            max_file_bytes: 100,
            max_transfer_bytes: 100,
            max_files: 2,
            chunk: 10,
        };
        let error = PhoneFileSender::new(
            3,
            vec![
                PickedFile {
                    name: "ok.txt".into(),
                    size: 1,
                },
                PickedFile {
                    name: ".hidden".into(),
                    size: 1,
                },
            ],
            limits,
        )
        .unwrap_err();
        assert_eq!(error, PhoneFilesError::BadName { index: 1 });
    }
}
