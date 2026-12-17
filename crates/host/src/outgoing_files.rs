//! Files from this computer to the viewer (`CONTROL_RECEIVE_FILES`).
//!
//! The person picks files in the host app ("Send files to Abu's iPhone"); the
//! shell hands the paths to [`crate::SessionCoordinator::send_files`], and the
//! session that serves that device runs [`run`]. The wire rules are the same
//! sans-IO [`FileSender`] the phones use in the other direction, so the viewer
//! answers with the receiver it already understands.
//!
//! A transfer is offered only when all of these hold, checked by the session:
//! the viewer said it can receive files, it is a paired device (not a one-off
//! visitor), and its record grants file exchange. The viewer then decides on
//! its own side where the files go.
//!
//! Logs carry the transfer id and counts, never a name or a path (plan 06,
//! security checklist).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use oyna_protocol::files::{
    CancelReason, FileSender, HOST_TRANSFER_BIT, ReplyStatus, SendFile, SendLimits, SenderEvent,
};
use oyna_protocol::{
    DEFAULT_CHUNK_BYTES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_FILES, DEFAULT_MAX_TRANSFER_BYTES,
};
use tokio::sync::mpsc;

/// How long the viewer has to answer the offer.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a running transfer may wait for credit or the final verdict.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// How a transfer to the viewer ended, for the host app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendFilesOutcome {
    /// The viewer saved `saved` of `total` files.
    Sent {
        /// Files the viewer saved.
        saved: u16,
        /// Files offered.
        total: u16,
    },
    /// The viewer said no before anything was sent.
    Refused(SendRefusal),
    /// The viewer stopped the transfer, or the session ended.
    Cancelled,
    /// Something on this computer went wrong (a file could not be read).
    Failed(String),
}

impl SendFilesOutcome {
    /// Whether every file reached the device.
    #[must_use]
    pub const fn delivered(&self) -> bool {
        matches!(self, Self::Sent { saved, total } if *saved == *total)
    }

    /// One plain sentence for the host app's banner, naming the device.
    #[must_use]
    pub fn sentence(&self, device: &str) -> String {
        match self {
            Self::Sent { saved, total } if saved == total => {
                let noun = if *saved == 1 { "file" } else { "files" };
                format!("Sent {saved} {noun} to {device}.")
            }
            Self::Sent { saved, total } => {
                format!("{device} saved {saved} of {total} files.")
            }
            Self::Refused(reason) => match reason {
                SendRefusal::NotSupported => format!(
                    "{device} can't receive files from here. Phones with the newest Oyna can; computers can't yet."
                ),
                SendRefusal::NoPermission => {
                    format!("{device} isn't allowed to exchange files with this computer.")
                }
                SendRefusal::Declined => format!("{device} didn't take the files."),
                SendRefusal::TooLarge => format!("The files are too large for {device}."),
                SendRefusal::NoSpace => format!("{device} doesn't have enough free space."),
                SendRefusal::BadName => format!("{device} can't use one of the file names."),
                SendRefusal::Busy => {
                    format!("{device} is already receiving files. Try again when it finishes.")
                }
                SendRefusal::NoAnswer => format!("{device} didn't answer."),
            },
            Self::Cancelled => format!("Sending to {device} stopped."),
            Self::Failed(message) => message.clone(),
        }
    }
}

/// Why a viewer refused files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendRefusal {
    /// The viewer cannot receive files (an older app, or it turned it off).
    NotSupported,
    /// The device may not exchange files with this host.
    NoPermission,
    /// The person on the device said no.
    Declined,
    /// Over the device's limits.
    TooLarge,
    /// The device is too full.
    NoSpace,
    /// A name the device cannot use.
    BadName,
    /// Another transfer is running.
    Busy,
    /// The device did not answer.
    NoAnswer,
}

impl SendRefusal {
    fn from_status(status: u8) -> Self {
        match ReplyStatus::from_wire(status) {
            Some(ReplyStatus::NoPermission) => Self::NoPermission,
            Some(ReplyStatus::TooLarge) => Self::TooLarge,
            Some(ReplyStatus::NoSpace) => Self::NoSpace,
            Some(ReplyStatus::BadName) => Self::BadName,
            Some(ReplyStatus::Busy) => Self::Busy,
            Some(ReplyStatus::Declined | ReplyStatus::Accepted) | None => Self::Declined,
        }
    }
}

/// One file the person picked, after a look at the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingFile {
    /// Where it is on this computer.
    pub path: PathBuf,
    /// The name the viewer sees: the path's last part.
    pub name: String,
    /// Its size now.
    pub size: u64,
}

/// Looks at the picked paths; folders and unreadable paths are refused.
///
/// # Errors
///
/// A sentence for the host app when a path is not a readable file.
pub fn plan(paths: &[PathBuf]) -> Result<Vec<OutgoingFile>, String> {
    if paths.is_empty() {
        return Err("No files were picked.".to_owned());
    }
    paths
        .iter()
        .map(|path| {
            let metadata = std::fs::metadata(path)
                .map_err(|_error| format!("{} cannot be read.", display_name(path)))?;
            if !metadata.is_file() {
                return Err(format!(
                    "{} is a folder; pick the files inside it.",
                    display_name(path)
                ));
            }
            Ok(OutgoingFile {
                path: path.clone(),
                name: display_name(path),
                size: metadata.len(),
            })
        })
        .collect()
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// A fresh transfer id with [`HOST_TRANSFER_BIT`] set.
#[must_use]
pub fn next_transfer_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(1);
    let low = NEXT.fetch_add(1, Ordering::Relaxed) & !HOST_TRANSFER_BIT;
    HOST_TRANSFER_BIT | low.max(1)
}

/// The limits a viewer's receiver enforces by default.
#[must_use]
pub const fn viewer_limits() -> SendLimits {
    SendLimits {
        max_file_bytes: DEFAULT_MAX_FILE_BYTES,
        max_transfer_bytes: DEFAULT_MAX_TRANSFER_BYTES,
        max_files: DEFAULT_MAX_FILES,
        chunk: DEFAULT_CHUNK_BYTES,
    }
}

/// Runs one transfer to the end.
///
/// `inbox` carries the viewer's packets for this transfer (types 21, 23, 24
/// and 25); the session routes them here by transfer id. Dropping the sender
/// side (the session ended) ends the transfer as cancelled.
pub async fn run(
    transfer_id: u32,
    files: Vec<OutgoingFile>,
    packet_tx: mpsc::Sender<Vec<u8>>,
    mut inbox: mpsc::Receiver<(u8, Vec<u8>)>,
) -> SendFilesOutcome {
    let picked: Vec<SendFile> = files
        .iter()
        .map(|file| SendFile {
            name: file.name.clone(),
            size: file.size,
        })
        .collect();
    let total = u16::try_from(files.len()).unwrap_or(u16::MAX);
    let mut sender = match FileSender::new(transfer_id, &picked, viewer_limits()) {
        Ok(sender) => sender,
        Err(error) => return SendFilesOutcome::Failed(plan_error_text(&error, &files)),
    };
    let Ok(offer) = sender.offer_packet() else {
        return SendFilesOutcome::Failed("Too many files to send at once.".to_owned());
    };
    tracing::info!(
        transfer = transfer_id,
        files = total,
        bytes = sender.total_bytes(),
        "offering files to the viewer"
    );
    if packet_tx.send(offer).await.is_err() {
        return SendFilesOutcome::Cancelled;
    }

    let mut reader = ChunkReader::default();
    let mut accepted = false;
    loop {
        // Send everything the credit allows before waiting again.
        while let Some(request) = sender.next_chunk() {
            let bytes =
                match reader.read(&files, request.file_index, request.offset, request.max_len) {
                    Ok(bytes) => bytes,
                    Err(message) => {
                        let cancel = sender.cancel_packet(CancelReason::Error);
                        let _ = packet_tx.send(cancel).await;
                        return SendFilesOutcome::Failed(message);
                    }
                };
            match sender.data_packet(request.file_index, request.offset, &bytes) {
                Ok(packet) => {
                    if packet_tx.send(packet).await.is_err() {
                        return SendFilesOutcome::Cancelled;
                    }
                }
                Err(_error) => {
                    // The file shrank under us: the read came back short or
                    // empty. The viewer must not keep a file of the wrong size.
                    let cancel = sender.cancel_packet(CancelReason::Error);
                    let _ = packet_tx.send(cancel).await;
                    return SendFilesOutcome::Failed(
                        "A file changed while it was being sent.".to_owned(),
                    );
                }
            }
        }
        let wait = if accepted {
            IDLE_TIMEOUT
        } else {
            REPLY_TIMEOUT
        };
        let Ok(next) = tokio::time::timeout(wait, inbox.recv()).await else {
            let cancel = sender.cancel_packet(CancelReason::Error);
            let _ = packet_tx.send(cancel).await;
            return if accepted {
                SendFilesOutcome::Cancelled
            } else {
                SendFilesOutcome::Refused(SendRefusal::NoAnswer)
            };
        };
        let Some((kind, payload)) = next else {
            return SendFilesOutcome::Cancelled;
        };
        match sender.on_packet(kind, &payload) {
            SenderEvent::Accepted => {
                accepted = true;
                tracing::info!(transfer = transfer_id, "the viewer took the files");
            }
            SenderEvent::Credit | SenderEvent::Ignored => {}
            SenderEvent::Refused { status } => {
                tracing::info!(
                    transfer = transfer_id,
                    status,
                    "the viewer refused the files"
                );
                return SendFilesOutcome::Refused(SendRefusal::from_status(status));
            }
            SenderEvent::HostCancelled { reason } => {
                tracing::info!(
                    transfer = transfer_id,
                    reason,
                    "the viewer stopped the transfer"
                );
                return SendFilesOutcome::Cancelled;
            }
            SenderEvent::Done { saved, .. } => {
                tracing::info!(
                    transfer = transfer_id,
                    saved,
                    total,
                    "the viewer saved the files"
                );
                return SendFilesOutcome::Sent { saved, total };
            }
            SenderEvent::Malformed => {
                let cancel = sender.cancel_packet(CancelReason::Error);
                let _ = packet_tx.send(cancel).await;
                return SendFilesOutcome::Failed(
                    "The device sent a reply this computer could not read.".to_owned(),
                );
            }
        }
    }
}

fn plan_error_text(error: &oyna_protocol::files::SendPlanError, files: &[OutgoingFile]) -> String {
    use oyna_protocol::files::SendPlanError;
    let name = |index: usize| {
        files
            .get(index)
            .map_or_else(String::new, |file| file.name.clone())
    };
    match error {
        SendPlanError::NothingToSend => "No files were picked.".to_owned(),
        SendPlanError::TooManyFiles { max } => format!("Send at most {max} files at once."),
        SendPlanError::FileTooLarge { index } => format!("{} is larger than 4 GB.", name(*index)),
        SendPlanError::TransferTooLarge => "The files are larger than 16 GB together.".to_owned(),
        SendPlanError::BadName { index, .. } => {
            format!("{} has a name the device cannot use.", name(*index))
        }
    }
}

/// Reads chunks in order, keeping the current file open.
#[derive(Debug, Default)]
struct ChunkReader {
    open: Option<(u16, File)>,
}

impl ChunkReader {
    fn read(
        &mut self,
        files: &[OutgoingFile],
        index: u16,
        offset: u64,
        max_len: u32,
    ) -> Result<Vec<u8>, String> {
        let file = files
            .get(usize::from(index))
            .ok_or_else(|| "A file went missing.".to_owned())?;
        let cant_read = || format!("{} could not be read.", file.name);
        if self.open.as_ref().is_none_or(|(open, _)| *open != index) {
            let handle = File::open(&file.path).map_err(|_error| cant_read())?;
            self.open = Some((index, handle));
        }
        let Some((_, handle)) = self.open.as_mut() else {
            return Err(cant_read());
        };
        handle
            .seek(SeekFrom::Start(offset))
            .map_err(|_error| cant_read())?;
        let mut buffer = vec![0u8; usize::try_from(max_len).unwrap_or(0)];
        let mut filled = 0;
        while filled < buffer.len() {
            let Some(rest) = buffer.get_mut(filled..) else {
                break;
            };
            match handle.read(rest) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_error) => return Err(cant_read()),
            }
        }
        buffer.truncate(filled);
        Ok(buffer)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::files::{FileReceiver, FileSink, SinkError};
    use oyna_protocol::{HEADER_SIZE, decode_header};

    #[derive(Debug, Default)]
    struct MemorySink {
        files: Vec<(String, Vec<u8>)>,
    }

    impl FileSink for MemorySink {
        fn begin(&mut self, _transfer: u32, _index: u16, name: &str) -> Result<(), SinkError> {
            self.files.push((name.to_owned(), Vec::new()));
            Ok(())
        }
        fn write(&mut self, _index: u16, bytes: &[u8]) -> Result<(), SinkError> {
            self.files.last_mut().unwrap().1.extend_from_slice(bytes);
            Ok(())
        }
        fn finish(&mut self, _index: u16, _size: u64) -> Result<String, SinkError> {
            Ok(self.files.last().unwrap().0.clone())
        }
        fn abort(&mut self) {}
        fn free_bytes(&self) -> u64 {
            u64::MAX
        }
    }

    fn split(frame: &[u8]) -> (u8, Vec<u8>) {
        let header = decode_header(frame).expect("header");
        (header.raw_type, frame[HEADER_SIZE..].to_vec())
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oyna-outgoing-{tag}-{}-{}",
            std::process::id(),
            next_transfer_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn host_transfer_ids_carry_the_host_bit() {
        for _ in 0..3 {
            let id = next_transfer_id();
            assert!(oyna_protocol::files::is_host_transfer(id));
            assert_ne!(id, HOST_TRANSFER_BIT);
        }
    }

    #[test]
    fn a_folder_is_refused_before_anything_is_offered() {
        let dir = temp_dir("folder");
        let error = plan(std::slice::from_ref(&dir)).unwrap_err();
        assert!(error.contains("folder"), "{error}");
        assert!(plan(&[]).is_err());
        assert!(plan(&[dir.join("missing.txt")]).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn files_reach_a_viewer_receiver_byte_for_byte() {
        let dir = temp_dir("whole");
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.join("photo.jpg"), &big).unwrap();
        std::fs::write(dir.join("empty.txt"), b"").unwrap();
        std::fs::write(dir.join("notes.txt"), b"hello").unwrap();
        let files = plan(&[
            dir.join("photo.jpg"),
            dir.join("empty.txt"),
            dir.join("notes.txt"),
        ])
        .unwrap();

        let (packet_tx, mut packet_rx) = mpsc::channel(8);
        let (inbox_tx, inbox_rx) = mpsc::channel(8);
        let id = next_transfer_id();
        let transfer = tokio::spawn(run(id, files, packet_tx, inbox_rx));

        // The viewer's side: the same receiver the host uses.
        let mut receiver = FileReceiver::with_defaults();
        let mut sink = MemorySink::default();
        while let Some(frame) = packet_rx.recv().await {
            let (kind, payload) = split(&frame);
            for out in receiver.on_packet(kind, &payload, &mut sink) {
                inbox_tx
                    .send((out.kind.wire_id(), out.payload))
                    .await
                    .unwrap();
            }
        }
        let outcome = transfer.await.unwrap();
        assert_eq!(outcome, SendFilesOutcome::Sent { saved: 3, total: 3 });
        assert_eq!(sink.files.len(), 3);
        assert_eq!(sink.files[0], ("photo.jpg".to_owned(), big));
        assert_eq!(sink.files[2], ("notes.txt".to_owned(), b"hello".to_vec()));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_refusal_ends_the_transfer_with_its_reason() {
        let dir = temp_dir("refused");
        std::fs::write(dir.join("a.txt"), b"abc").unwrap();
        let files = plan(&[dir.join("a.txt")]).unwrap();
        let (packet_tx, mut packet_rx) = mpsc::channel(8);
        let (inbox_tx, inbox_rx) = mpsc::channel(8);
        let id = next_transfer_id();
        let transfer = tokio::spawn(run(id, files, packet_tx, inbox_rx));
        let _offer = packet_rx.recv().await.unwrap();
        let reply = oyna_protocol::FileReply {
            transfer_id: id,
            status: ReplyStatus::NoSpace.wire_id(),
            credit: 0,
        }
        .encode();
        inbox_tx
            .send((oyna_protocol::TYPE_FILE_REPLY, reply))
            .await
            .unwrap();
        assert_eq!(
            transfer.await.unwrap(),
            SendFilesOutcome::Refused(SendRefusal::NoSpace)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_session_that_ends_cancels_the_transfer() {
        let dir = temp_dir("ended");
        std::fs::write(dir.join("a.txt"), b"abc").unwrap();
        let files = plan(&[dir.join("a.txt")]).unwrap();
        let (packet_tx, mut packet_rx) = mpsc::channel(8);
        let (inbox_tx, inbox_rx) = mpsc::channel(8);
        let transfer = tokio::spawn(run(next_transfer_id(), files, packet_tx, inbox_rx));
        let _offer = packet_rx.recv().await.unwrap();
        drop(inbox_tx);
        assert_eq!(transfer.await.unwrap(), SendFilesOutcome::Cancelled);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
