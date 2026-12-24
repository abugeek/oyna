//! Files from the computer to this phone (`CONTROL_RECEIVE_FILES`).
//!
//! The person picks files in the Mac or Windows app and names this phone; the
//! host offers them with a transfer id that has
//! [`oyna_protocol::files::HOST_TRANSFER_BIT`] set. The phone's session hands
//! every such packet to [`PhoneFileReceiver`], writes the frames it returns,
//! and shows the events. The same sans-IO receiver the hosts use decides what
//! is accepted, so names, sizes, free space and partial files follow one set
//! of rules on every platform.
//!
//! The phone only tells the host it can receive (control 32) on a session the
//! host marked `sendFiles`, which a host offers to a paired device only.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use oyna_protocol::files::fs_unix::UnixFileSink;
use oyna_protocol::files::{
    FileData, FileDone, FileLimits, FileOffer, FileReceiver, FileReply, OutPacket, ReplyStatus,
    is_host_transfer,
};
use oyna_protocol::{
    PacketType, TYPE_FILE_CANCEL, TYPE_FILE_DATA, TYPE_FILE_OFFER, files::codec::peek_transfer_id,
};
use oyna_viewer::HostFeatures;

use crate::lock;
use crate::phone_files::PhoneFilesRefusal;

/// Whether the host offers to send files to this phone (`sendFiles`).
///
/// Only then does the shell send control 32 (receive files) with value 1.
#[uniffi::export]
pub fn phone_send_files_offered(capabilities: Vec<u8>) -> bool {
    HostFeatures::parse(&capabilities)
        .and_then(|features| features.send_files)
        .is_some_and(oyna_viewer::HostFeatureVersion::is_usable)
}

/// Whether the host offers automatic clipboard sync (`clipboardSync`).
///
/// Only then does the shell show the switch and send control 31 (clipboard
/// sync) with value 1 when it is on.
#[uniffi::export]
pub fn phone_clipboard_sync_offered(capabilities: Vec<u8>) -> bool {
    HostFeatures::parse(&capabilities)
        .and_then(|features| features.clipboard_sync)
        .is_some_and(oyna_viewer::HostFeatureVersion::is_usable)
}

/// Whether pictures travel on the clipboard with this host, not only text
/// (`clipboardPictures`). Only then does the shell send one (type 51).
#[uniffi::export]
pub fn phone_clipboard_pictures_offered(capabilities: Vec<u8>) -> bool {
    HostFeatures::parse(&capabilities)
        .and_then(|features| features.clipboard_pictures)
        .is_some_and(oyna_viewer::HostFeatureVersion::is_usable)
}

/// Whether these bytes are a clipboard picture the other side accepts: one PNG
/// or JPEG file, within the size limits. The shell checks a picture both before
/// it sends one and before it decodes one from the host.
#[uniffi::export]
pub fn phone_clipboard_picture_ok(picture: Vec<u8>) -> bool {
    oyna_protocol::clipboard_picture_info(&picture).is_some()
}

/// Whether a host packet belongs to a transfer the host started.
///
/// Types 20 (offer) and 22 (data) always do; type 24 (cancel) does when its
/// transfer id has the host bit. Everything else goes to the phone's own
/// [`crate::phone_files::PhoneFileSender`] as before.
#[uniffi::export]
pub fn phone_file_packet_is_incoming(kind: u8, payload: Vec<u8>) -> bool {
    match kind {
        TYPE_FILE_OFFER | TYPE_FILE_DATA => true,
        TYPE_FILE_CANCEL => peek_transfer_id(&payload).is_some_and(is_host_transfer),
        _ => false,
    }
}

/// Why the folder for received files cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, uniffi::Error)]
pub enum PhoneReceiveError {
    /// The folder could not be created or opened.
    #[error("the folder for received files cannot be used")]
    Folder,
}

/// What a host packet meant for the person.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PhoneReceiveEvent {
    /// The host offered files and this phone took them.
    Started {
        /// The host's name for the computer is not in the offer; the shell
        /// already knows which computer it is connected to.
        files: u16,
        /// Sum of every file's size.
        total_bytes: u64,
        /// The offered names, already cleaned.
        names: Vec<String>,
    },
    /// The offer was refused here (too large, no space, a bad name, busy).
    Refused {
        /// Why, in one word.
        reason: PhoneFilesRefusal,
    },
    /// More bytes arrived.
    Progress {
        /// Bytes saved so far.
        received_bytes: u64,
        /// Sum of every file's size.
        total_bytes: u64,
    },
    /// Every file was saved (or as many as could be).
    Finished {
        /// The names on disk, in the offered order.
        saved: Vec<String>,
        /// Whether every offered file was saved.
        complete: bool,
    },
    /// The host stopped, or a write failed; partial files were removed.
    Cancelled,
    /// Not for the transfer that is running; nothing to show.
    Ignored,
}

/// One packet's result: frames to write to the host, then what to show.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PhoneReceiveStep {
    /// Framed OYN1 packets for the session's writer, in order.
    pub frames: Vec<Vec<u8>>,
    /// What happened.
    pub event: PhoneReceiveEvent,
}

#[derive(Debug)]
struct ReceiveState {
    receiver: FileReceiver,
    sink: UnixFileSink,
    received: u64,
    total: u64,
    offered: u16,
}

/// Receives files from the host into one folder the shell picks.
///
/// iOS passes `Documents/Received` (shown in the Files app); Android passes an
/// app folder and moves each saved file into Downloads.
#[derive(Debug, uniffi::Object)]
pub struct PhoneFileReceiver {
    directory: PathBuf,
    inner: Mutex<ReceiveState>,
}

#[uniffi::export]
impl PhoneFileReceiver {
    /// Opens (and creates) `directory` for received files.
    ///
    /// # Errors
    ///
    /// [`PhoneReceiveError::Folder`] when the folder cannot be used.
    #[uniffi::constructor]
    pub fn new(directory: String) -> Result<Arc<Self>, PhoneReceiveError> {
        let directory = PathBuf::from(directory);
        let sink = UnixFileSink::open_in(&directory).map_err(|_error| PhoneReceiveError::Folder)?;
        Ok(Arc::new(Self {
            directory,
            inner: Mutex::new(ReceiveState {
                receiver: FileReceiver::new(FileLimits::default()),
                sink,
                received: 0,
                total: 0,
                offered: 0,
            }),
        }))
    }

    /// The folder files are saved in.
    pub fn directory(&self) -> String {
        self.directory.to_string_lossy().into_owned()
    }

    /// Applies one host packet of type 20, 22 or 24.
    pub fn on_packet(&self, kind: u8, payload: Vec<u8>) -> PhoneReceiveStep {
        let mut guard = lock(&self.inner);
        let state = &mut *guard;
        let was_receiving = state.receiver.is_receiving();
        let offer = (kind == TYPE_FILE_OFFER)
            .then(|| FileOffer::decode(&payload).ok())
            .flatten();
        let data_len = (kind == TYPE_FILE_DATA)
            .then(|| FileData::decode(&payload).ok().map(|data| data.bytes.len()))
            .flatten();
        let out = state.receiver.on_packet(kind, &payload, &mut state.sink);
        let frames: Vec<Vec<u8>> = out.iter().map(OutPacket::frame).collect();
        let event = Self::event(state, kind, offer.as_ref(), data_len, was_receiving, &out);
        PhoneReceiveStep { frames, event }
    }

    /// Stops a running transfer from this side (the person tapped Stop, or the
    /// session is closing). Returns the `fileCancel` frame to send, if any.
    pub fn cancel(&self) -> Option<Vec<u8>> {
        let mut guard = lock(&self.inner);
        let state = &mut *guard;
        let id = state.receiver.active_transfer()?;
        state.receiver.abort(&mut state.sink);
        Some(oyna_protocol::packet(
            TYPE_FILE_CANCEL,
            0,
            &oyna_protocol::files::codec::cancel_payload(
                id,
                oyna_protocol::files::CancelReason::User,
            ),
        ))
    }

    /// Whether a transfer is running.
    pub fn is_receiving(&self) -> bool {
        lock(&self.inner).receiver.is_receiving()
    }
}

impl PhoneFileReceiver {
    fn event(
        state: &mut ReceiveState,
        kind: u8,
        offer: Option<&FileOffer>,
        data_len: Option<usize>,
        was_receiving: bool,
        out: &[OutPacket],
    ) -> PhoneReceiveEvent {
        for packet in out {
            match packet.kind {
                PacketType::FileDone => {
                    let saved = state.receiver.saved_names().to_vec();
                    let complete = FileDone::decode(&packet.payload)
                        .is_ok_and(|done| done.status == 0 && done.saved_count == state.offered);
                    return PhoneReceiveEvent::Finished { saved, complete };
                }
                PacketType::FileCancel => return PhoneReceiveEvent::Cancelled,
                _ => {}
            }
        }
        match kind {
            TYPE_FILE_OFFER => {
                let Some(reply) = out
                    .iter()
                    .find(|packet| packet.kind == PacketType::FileReply)
                    .and_then(|packet| FileReply::decode(&packet.payload).ok())
                else {
                    return PhoneReceiveEvent::Ignored;
                };
                if reply.status != ReplyStatus::Accepted.wire_id() {
                    return PhoneReceiveEvent::Refused {
                        reason: crate::phone_files::refusal(reply.status),
                    };
                }
                let Some(offer) = offer else {
                    return PhoneReceiveEvent::Ignored;
                };
                state.received = 0;
                state.total = offer.total_bytes;
                state.offered = offer.file_count;
                PhoneReceiveEvent::Started {
                    files: offer.file_count,
                    total_bytes: offer.total_bytes,
                    names: offer.files.iter().map(|file| file.name.clone()).collect(),
                }
            }
            TYPE_FILE_DATA if state.receiver.is_receiving() => {
                state.received = state
                    .received
                    .saturating_add(data_len.map_or(0, |len| len as u64));
                PhoneReceiveEvent::Progress {
                    received_bytes: state.received,
                    total_bytes: state.total,
                }
            }
            TYPE_FILE_CANCEL if was_receiving && !state.receiver.is_receiving() => {
                PhoneReceiveEvent::Cancelled
            }
            _ => PhoneReceiveEvent::Ignored,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use oyna_protocol::files::{FileSender, HOST_TRANSFER_BIT, SendFile, SendLimits, SenderEvent};
    use oyna_protocol::{HEADER_SIZE, decode_header};

    fn split(frame: &[u8]) -> (u8, Vec<u8>) {
        let header = decode_header(frame).unwrap();
        (header.raw_type, frame[HEADER_SIZE..].to_vec())
    }

    #[test]
    fn a_host_transfer_lands_in_the_folder_byte_for_byte() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Received");
        let receiver =
            PhoneFileReceiver::new(folder.to_string_lossy().into_owned()).expect("folder");
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
        let mut sender = FileSender::new(
            HOST_TRANSFER_BIT | 7,
            &[SendFile {
                name: "notes.txt".to_owned(),
                size: body.len() as u64,
            }],
            SendLimits {
                max_file_bytes: u64::MAX,
                max_transfer_bytes: u64::MAX,
                max_files: 100,
                chunk: 64 * 1024,
            },
        )
        .unwrap();

        let (kind, payload) = split(&sender.offer_packet().unwrap());
        assert!(phone_file_packet_is_incoming(kind, payload.clone()));
        let step = receiver.on_packet(kind, payload);
        assert!(matches!(
            step.event,
            PhoneReceiveEvent::Started { files: 1, .. }
        ));
        let mut to_host = step.frames;
        let mut finished = None;
        while finished.is_none() {
            for frame in std::mem::take(&mut to_host) {
                let (kind, payload) = split(&frame);
                let _: SenderEvent = sender.on_packet(kind, &payload);
            }
            while let Some(chunk) = sender.next_chunk() {
                let start = usize::try_from(chunk.offset).unwrap();
                let end = (start + chunk.max_len as usize).min(body.len());
                let frame = sender
                    .data_packet(chunk.file_index, chunk.offset, &body[start..end])
                    .unwrap();
                let (kind, payload) = split(&frame);
                let step = receiver.on_packet(kind, payload);
                to_host.extend(step.frames);
                if let PhoneReceiveEvent::Finished { saved, complete } = step.event {
                    finished = Some((saved, complete));
                }
            }
        }
        assert_eq!(finished, Some((vec!["notes.txt".to_owned()], true)));
        assert_eq!(std::fs::read(folder.join("notes.txt")).unwrap(), body);
    }

    #[test]
    fn the_phones_own_cancels_are_not_incoming() {
        let own = oyna_protocol::files::codec::cancel_payload(
            5,
            oyna_protocol::files::CancelReason::User,
        );
        assert!(!phone_file_packet_is_incoming(TYPE_FILE_CANCEL, own));
        let host = oyna_protocol::files::codec::cancel_payload(
            HOST_TRANSFER_BIT | 5,
            oyna_protocol::files::CancelReason::User,
        );
        assert!(phone_file_packet_is_incoming(TYPE_FILE_CANCEL, host));
    }

    #[test]
    fn capabilities_say_what_the_host_offers() {
        let paired =
            br#"{"version":1,"clipboardSync":{"version":1},"clipboardPictures":{"version":1},"sendFiles":{"version":1}}"#.to_vec();
        assert!(phone_send_files_offered(paired.clone()));
        assert!(phone_clipboard_pictures_offered(paired.clone()));
        assert!(phone_clipboard_sync_offered(paired));
        let visitor = br#"{"version":1,"clipboard":true}"#.to_vec();
        assert!(!phone_send_files_offered(visitor.clone()));
        assert!(!phone_clipboard_pictures_offered(visitor.clone()));
        assert!(!phone_clipboard_sync_offered(visitor));
        assert!(!phone_clipboard_picture_ok(b"words".to_vec()));
    }
}
