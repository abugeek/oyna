//! Clipboard sync and files to the viewer: the per-session state for the two
//! features a paired device opts into after the capabilities.
//!
//! Both are offered only to a paired device (never a one-off visitor), and
//! every use is checked again against [`ViewerAccess::allows`].

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use oyna_protocol::files::codec::peek_transfer_id;
use oyna_protocol::files::is_host_transfer;
use oyna_protocol::{CLIPBOARD_ONLY_NEW_PICTURE, CLIPBOARD_TAKES_PICTURES};
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::backend::Clipboard;
use crate::clipboard_pictures::ClipboardPictures;
use crate::clipboard_sync::{ClipboardNews, ClipboardSync};
use crate::observer::HostObserver;
use crate::outgoing_files::{self, SendFilesOutcome, SendRefusal};
use crate::permissions::HostAction;

/// A transfer from this computer that is still running.
#[derive(Debug)]
struct Outgoing {
    transfer_id: u32,
    inbox: mpsc::Sender<(u8, Vec<u8>)>,
    task: tokio::task::JoinHandle<()>,
}

/// What the session knows about clipboard sync and files to the viewer.
#[derive(Debug)]
pub(crate) struct SessionExtras {
    pub(crate) stroke: crate::marks::Stroke,
    clipboard_sync: ClipboardSync,
    clipboard_pictures: ClipboardPictures,
    clipboard_sync_offered: bool,
    send_files_offered: bool,
    viewer_receives_files: bool,
    outgoing: Option<Outgoing>,
}

impl SessionExtras {
    /// Decides what this viewer is offered.
    pub(crate) fn new(access: ViewerAccess, paired: bool) -> Self {
        let paired_device = paired && !access.one_off();
        Self {
            stroke: crate::marks::Stroke::default(),
            clipboard_sync: ClipboardSync::new(),
            clipboard_pictures: ClipboardPictures::default(),
            clipboard_sync_offered: paired_device
                && access.may_eventually_allow(HostAction::ClipboardRead)
                && access.may_eventually_allow(HostAction::ClipboardWrite),
            send_files_offered: paired_device
                && access.may_eventually_allow(HostAction::FileTransfer),
            viewer_receives_files: false,
            outgoing: None,
        }
    }

    pub(crate) const fn clipboard_sync_offered(&self) -> bool {
        self.clipboard_sync_offered
    }

    pub(crate) const fn send_files_offered(&self) -> bool {
        self.send_files_offered
    }

    /// `CONTROL_CLIPBOARD_SYNC`: returns the text to push now, if any. A
    /// picture goes out on its own as soon as it has been read.
    pub(crate) fn set_clipboard_sync(
        &mut self,
        value: u32,
        access: ViewerAccess,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> Option<String> {
        if !self.clipboard_sync_offered {
            return None;
        }
        let now = Instant::now();
        let allowed = access.allows(HostAction::ClipboardRead, now)
            && access.allows(HostAction::ClipboardWrite, now);
        let news = self.clipboard_sync.set_enabled(
            value != 0 && allowed,
            value & CLIPBOARD_TAKES_PICTURES != 0,
            clipboard.as_ref(),
        );
        self.deliver(news, clipboard, packet_tx)
    }

    /// `CONTROL_CLIPBOARD_READ`, already allowed: the text to answer with, or
    /// `None` when a picture is on its way instead.
    pub(crate) fn read_clipboard(
        &self,
        value: u32,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> Option<String> {
        let text = clipboard.read_text().unwrap_or_default();
        let takes_pictures = value & CLIPBOARD_TAKES_PICTURES != 0;
        if text.is_empty() && takes_pictures && clipboard.carries_pictures() {
            let only_new = value & CLIPBOARD_ONLY_NEW_PICTURE != 0;
            self.clipboard_pictures
                .asked(only_new, clipboard, packet_tx);
            return None;
        }
        if !text.is_empty() {
            self.clipboard_pictures.forget();
        }
        Some(text)
    }

    /// A text the viewer wrote here; it must not bounce back.
    pub(crate) fn remember_clipboard(&mut self, text: &str) {
        self.clipboard_sync.remember(text);
        self.clipboard_pictures.forget();
    }

    /// A picture from the viewer, already allowed. `false` when this host does
    /// not take it.
    pub(crate) fn write_clipboard_picture(
        &mut self,
        picture: Vec<u8>,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> bool {
        let taken = clipboard.carries_pictures()
            && self.clipboard_pictures.write(picture, clipboard, packet_tx);
        if taken {
            self.clipboard_sync.forget_text();
        }
        taken
    }

    /// Called on the session tick: the host's new clipboard text, if any.
    pub(crate) fn poll_clipboard(
        &mut self,
        access: ViewerAccess,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> Option<String> {
        if !self.clipboard_sync.enabled() {
            return None;
        }
        if !access.allows(HostAction::ClipboardRead, Instant::now()) {
            return None;
        }
        let news = self.clipboard_sync.poll(clipboard.as_ref(), Instant::now());
        self.deliver(news, clipboard, packet_tx)
    }

    fn deliver(
        &self,
        news: Option<ClipboardNews>,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> Option<String> {
        match news? {
            ClipboardNews::Text(text) => {
                self.clipboard_pictures.forget();
                Some(text)
            }
            ClipboardNews::Picture => {
                self.clipboard_pictures.changed(clipboard, packet_tx);
                None
            }
        }
    }

    /// `CONTROL_RECEIVE_FILES`.
    pub(crate) fn set_viewer_receives_files(&mut self, on: bool) {
        self.viewer_receives_files = on && self.send_files_offered;
    }

    /// Routes the viewer's answers to a transfer this computer started.
    ///
    /// Returns `true` when the packet belonged to such a transfer (whether or
    /// not one is running), so the receiver for the other direction never
    /// sees it.
    pub(crate) fn route_file_packet(&mut self, kind: u8, payload: &[u8]) -> bool {
        let Some(id) = peek_transfer_id(payload) else {
            return false;
        };
        if !is_host_transfer(id) {
            return false;
        }
        if let Some(outgoing) = self.outgoing.as_ref()
            && outgoing.transfer_id == id
            && outgoing.inbox.try_send((kind, payload.to_vec())).is_err()
        {
            tracing::debug!(transfer = id, "outgoing transfer inbox full or closed");
        }
        true
    }

    fn busy(&mut self) -> bool {
        if self.outgoing.as_ref().is_some_and(|o| o.task.is_finished()) {
            self.outgoing = None;
        }
        self.outgoing.is_some()
    }

    /// Files the person picked on this computer for this viewer.
    pub(crate) fn send_files(
        &mut self,
        paths: &[PathBuf],
        peer: SocketAddr,
        access: ViewerAccess,
        packet_tx: &mpsc::Sender<Vec<u8>>,
        observer: &Arc<dyn HostObserver>,
    ) {
        let refuse = |outcome: SendFilesOutcome| observer.files_sent(peer, &outcome);
        if !self.send_files_offered || !self.viewer_receives_files {
            refuse(SendFilesOutcome::Refused(SendRefusal::NotSupported));
            return;
        }
        if !access.allows(HostAction::FileTransfer, Instant::now()) {
            refuse(SendFilesOutcome::Refused(SendRefusal::NoPermission));
            return;
        }
        if self.busy() {
            refuse(SendFilesOutcome::Refused(SendRefusal::Busy));
            return;
        }
        let files = match outgoing_files::plan(paths) {
            Ok(files) => files,
            Err(message) => {
                refuse(SendFilesOutcome::Failed(message));
                return;
            }
        };
        let transfer_id = outgoing_files::next_transfer_id();
        let (inbox, inbox_rx) = mpsc::channel(64);
        let packet_tx = packet_tx.clone();
        let observer = Arc::clone(observer);
        let task = tokio::spawn(async move {
            let outcome = outgoing_files::run(transfer_id, files, packet_tx, inbox_rx).await;
            observer.files_sent(peer, &outcome);
        });
        self.outgoing = Some(Outgoing {
            transfer_id,
            inbox,
            task,
        });
    }

    /// The session is ending: a running transfer ends as cancelled.
    pub(crate) fn finish(&mut self) {
        // Dropping the inbox ends `outgoing_files::run`, which reports
        // `Cancelled` to the app on its own.
        self.outgoing = None;
    }
}
