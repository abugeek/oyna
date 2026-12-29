//! Pictures on the clipboard, read and written away from the session's loop.
//!
//! Turning a screenshot into a PNG, or a PNG into a bitmap other apps can
//! paste, takes tens of milliseconds, sometimes more. The session's loop also
//! carries the viewer's mouse and keys, so that work runs on a blocking thread,
//! one picture at a time. If a second picture is waiting when a third arrives,
//! the newest wins: a clipboard only ever holds one thing.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oyna_protocol::{
    CLIPBOARD_FLAG_SYNC, clipboard_packet, clipboard_picture_info, clipboard_picture_packet,
    notice_packet,
};
use tokio::sync::mpsc;

use crate::backend::Clipboard;

/// What the blocking thread does next.
#[derive(Debug)]
enum Job {
    /// Put the viewer's picture on this clipboard.
    Write(Vec<u8>),
    /// Send this clipboard's picture because it changed.
    Changed,
    /// Send this clipboard's picture because the viewer asked for it.
    Asked {
        /// The viewer looks by itself: say nothing unless there is a picture it
        /// does not have. A person who asked gets an answer either way.
        only_new: bool,
    },
}

#[derive(Debug, Default)]
struct Lane {
    running: bool,
    next: Option<Job>,
    /// The system's change counter right after a viewer's picture was written
    /// here: a change with this number is our own.
    ours: Option<u64>,
    /// The picture both sides last agreed on.
    last: Option<u64>,
}

/// One session's picture lane.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClipboardPictures {
    lane: Arc<Mutex<Lane>>,
}

impl ClipboardPictures {
    /// Writes the viewer's picture to this clipboard. `false` when it is not a
    /// picture this host accepts.
    pub(crate) fn write(
        &self,
        picture: Vec<u8>,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) -> bool {
        if clipboard_picture_info(&picture).is_none() {
            return false;
        }
        self.submit(Job::Write(picture), clipboard, packet_tx);
        true
    }

    /// The clipboard changed and holds no text: send its picture, if it has a
    /// new one.
    pub(crate) fn changed(
        &self,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) {
        self.submit(Job::Changed, clipboard, packet_tx);
    }

    /// The viewer asked for the clipboard and it holds no text.
    pub(crate) fn asked(
        &self,
        only_new: bool,
        clipboard: &Arc<dyn Clipboard>,
        packet_tx: &mpsc::Sender<Vec<u8>>,
    ) {
        self.submit(Job::Asked { only_new }, clipboard, packet_tx);
    }

    /// Text was exchanged, so the last picture is gone from both clipboards.
    pub(crate) fn forget(&self) {
        self.lock().last = None;
    }

    fn lock(&self) -> MutexGuard<'_, Lane> {
        self.lane.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit(&self, job: Job, clipboard: &Arc<dyn Clipboard>, packet_tx: &mpsc::Sender<Vec<u8>>) {
        {
            let mut lane = self.lock();
            lane.next = Some(job);
            if lane.running {
                return;
            }
            lane.running = true;
        }
        let pictures = self.clone();
        let clipboard = Arc::clone(clipboard);
        let packet_tx = packet_tx.clone();
        tokio::task::spawn_blocking(move || {
            loop {
                let job = {
                    let mut lane = pictures.lock();
                    let Some(job) = lane.next.take() else {
                        lane.running = false;
                        return;
                    };
                    job
                };
                pictures.run(job, clipboard.as_ref(), &packet_tx);
            }
        });
    }

    fn run(&self, job: Job, clipboard: &dyn Clipboard, packet_tx: &mpsc::Sender<Vec<u8>>) {
        match job {
            Job::Write(picture) => {
                if clipboard.write_picture(&picture) {
                    tracing::info!(bytes = picture.len(), "clipboard picture updated");
                    let mut lane = self.lock();
                    lane.ours = clipboard.change_count();
                    lane.last = Some(fingerprint(&picture));
                } else {
                    tracing::warn!("clipboard picture update failed");
                    send(
                        packet_tx,
                        notice_packet("Could not update the host clipboard"),
                    );
                }
            }
            Job::Changed => {
                if let Some(picture) = self.new_picture(clipboard)
                    && let Some(packet) = clipboard_picture_packet(&picture, CLIPBOARD_FLAG_SYNC)
                {
                    tracing::info!(
                        bytes = picture.len(),
                        "clipboard picture synced to the viewer"
                    );
                    send(packet_tx, packet);
                }
            }
            Job::Asked { only_new } => {
                let picture = if only_new {
                    self.new_picture(clipboard)
                } else {
                    clipboard.read_picture().inspect(|picture| {
                        self.lock().last = Some(fingerprint(picture));
                    })
                };
                tracing::info!(
                    bytes = picture.as_ref().map_or(0, Vec::len),
                    only_new,
                    "clipboard picture read"
                );
                let packet = picture.and_then(|picture| clipboard_picture_packet(&picture, 0));
                match packet {
                    Some(packet) => send(packet_tx, packet),
                    None if only_new => {}
                    None => send(packet_tx, clipboard_packet("")),
                }
            }
        }
    }

    /// This clipboard's picture, unless the viewer has it already.
    fn new_picture(&self, clipboard: &dyn Clipboard) -> Option<Vec<u8>> {
        let count = clipboard.change_count();
        if count.is_some() && self.lock().ours == count {
            return None;
        }
        let picture = clipboard.read_picture()?;
        let print = Some(fingerprint(&picture));
        let known = std::mem::replace(&mut self.lock().last, print);
        (known != print).then_some(picture)
    }
}

fn send(packet_tx: &mpsc::Sender<Vec<u8>>, packet: Vec<u8>) {
    if let Err(error) = packet_tx.blocking_send(packet) {
        tracing::debug!(?error, "the session ended before its clipboard picture");
    }
}

fn fingerprint(picture: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    picture.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::{HEADER_SIZE, TYPE_CLIPBOARD, TYPE_CLIPBOARD_PICTURE};
    use std::time::Duration;

    #[derive(Debug, Default)]
    struct Desk {
        picture: Mutex<Option<Vec<u8>>>,
        count: Mutex<u64>,
        refuses: bool,
    }

    impl Desk {
        fn copy(&self, picture: &[u8]) {
            *self.picture.lock().unwrap() = Some(picture.to_vec());
            *self.count.lock().unwrap() += 1;
        }
    }

    impl Clipboard for Desk {
        fn read_text(&self) -> Option<String> {
            None
        }
        fn write_text(&self, _text: &str) -> bool {
            false
        }
        fn change_count(&self) -> Option<u64> {
            Some(*self.count.lock().unwrap())
        }
        fn carries_pictures(&self) -> bool {
            true
        }
        fn read_picture(&self) -> Option<Vec<u8>> {
            self.picture.lock().unwrap().clone()
        }
        fn write_picture(&self, picture: &[u8]) -> bool {
            // A real clipboard hands a picture back re-encoded.
            let mut stored = picture.to_vec();
            stored.push(0);
            if !self.refuses {
                self.copy(&stored);
            }
            !self.refuses
        }
    }

    fn png(tag: u8) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x02\0\0\0\x03".to_vec();
        bytes.push(tag);
        bytes
    }

    async fn next(rx: &mut mpsc::Receiver<Vec<u8>>) -> Option<Vec<u8>> {
        tokio::time::timeout(Duration::from_millis(300), rx.recv())
            .await
            .ok()
            .flatten()
    }

    #[tokio::test]
    async fn a_new_picture_goes_out_once() {
        let desk = Arc::new(Desk::default());
        let clipboard: Arc<dyn Clipboard> = desk.clone();
        let (tx, mut rx) = mpsc::channel(4);
        let pictures = ClipboardPictures::default();
        desk.copy(&png(1));
        pictures.changed(&clipboard, &tx);
        let frame = next(&mut rx).await.unwrap();
        assert_eq!(frame[4], TYPE_CLIPBOARD_PICTURE);
        assert_eq!(frame[5], CLIPBOARD_FLAG_SYNC);
        assert_eq!(&frame[HEADER_SIZE..], &png(1)[..]);
        pictures.changed(&clipboard, &tx);
        assert_eq!(next(&mut rx).await, None);
        // After text took its place, the same picture is news again.
        pictures.forget();
        pictures.changed(&clipboard, &tx);
        assert!(next(&mut rx).await.is_some());
    }

    #[tokio::test]
    async fn the_viewers_picture_does_not_bounce_back() {
        let desk = Arc::new(Desk::default());
        let clipboard: Arc<dyn Clipboard> = desk.clone();
        let (tx, mut rx) = mpsc::channel(4);
        let pictures = ClipboardPictures::default();
        assert!(pictures.write(png(7), &clipboard, &tx));
        pictures.changed(&clipboard, &tx);
        assert_eq!(next(&mut rx).await, None);
        // The person copies something else here: that one goes out.
        desk.copy(&png(8));
        pictures.changed(&clipboard, &tx);
        assert_eq!(&next(&mut rx).await.unwrap()[HEADER_SIZE..], &png(8)[..]);
    }

    #[tokio::test]
    async fn what_is_not_a_picture_never_reaches_the_clipboard() {
        let desk = Arc::new(Desk::default());
        let clipboard: Arc<dyn Clipboard> = desk.clone();
        let (tx, _rx) = mpsc::channel(4);
        assert!(!ClipboardPictures::default().write(b"MZ".to_vec(), &clipboard, &tx));
        assert_eq!(desk.read_picture(), None);
    }

    #[tokio::test]
    async fn a_question_always_gets_an_answer() {
        let desk = Arc::new(Desk::default());
        let clipboard: Arc<dyn Clipboard> = desk.clone();
        let (tx, mut rx) = mpsc::channel(4);
        let pictures = ClipboardPictures::default();
        pictures.asked(false, &clipboard, &tx);
        let empty = next(&mut rx).await.unwrap();
        assert_eq!((empty[4], empty.len()), (TYPE_CLIPBOARD, HEADER_SIZE));
        desk.copy(&png(1));
        pictures.asked(false, &clipboard, &tx);
        let frame = next(&mut rx).await.unwrap();
        assert_eq!((frame[4], frame[5]), (TYPE_CLIPBOARD_PICTURE, 0));
        // Asked again, the person gets it again.
        pictures.asked(false, &clipboard, &tx);
        assert!(next(&mut rx).await.is_some());
    }

    #[tokio::test]
    async fn a_viewer_that_looks_by_itself_hears_only_news() {
        let desk = Arc::new(Desk::default());
        let clipboard: Arc<dyn Clipboard> = desk.clone();
        let (tx, mut rx) = mpsc::channel(4);
        let pictures = ClipboardPictures::default();
        pictures.asked(true, &clipboard, &tx);
        assert_eq!(next(&mut rx).await, None);
        desk.copy(&png(1));
        pictures.asked(true, &clipboard, &tx);
        assert!(next(&mut rx).await.is_some());
        pictures.asked(true, &clipboard, &tx);
        assert_eq!(next(&mut rx).await, None);
    }

    #[tokio::test]
    async fn a_refusal_is_told_to_the_viewer() {
        let clipboard: Arc<dyn Clipboard> = Arc::new(Desk {
            refuses: true,
            ..Desk::default()
        });
        let (tx, mut rx) = mpsc::channel(4);
        assert!(ClipboardPictures::default().write(png(1), &clipboard, &tx));
        let notice = next(&mut rx).await.unwrap();
        assert_eq!(notice[4], oyna_protocol::TYPE_NOTICE);
    }
}
