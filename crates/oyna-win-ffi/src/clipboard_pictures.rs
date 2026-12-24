//! Pictures between this PC's clipboard and the one a session shows.
//!
//! The shell never handles the bytes: it says "send what is on the clipboard"
//! and hears "a picture arrived". Encoding and decoding take a moment, so both
//! run on a thread of their own, one at a time.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::session::SessionInner;

/// What this PC and the host last agreed on.
#[derive(Debug, Default, Clone, Copy)]
struct Agreed {
    /// The clipboard's sequence number when the two last held the same picture.
    sequence: Option<u64>,
    /// That picture.
    picture: Option<u64>,
}

/// One session's side of the clipboard.
#[derive(Debug, Default)]
pub(crate) struct SharedPictures {
    /// The shell asked for the host's clipboard. Until it does, a picture the
    /// host sends is not taken.
    wanted: AtomicBool,
    agreed: Mutex<Agreed>,
}

impl SharedPictures {
    pub(crate) fn want(&self) {
        self.wanted.store(true, Ordering::Release);
    }

    pub(crate) fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
    }
}

/// Where the pictures live: the real clipboard, or a pretend one in tests.
trait Desk {
    fn sequence(&self) -> u64;
    fn read(&self) -> Option<Vec<u8>>;
    fn write(&self, picture: &[u8]) -> bool;
}

/// Sends this PC's picture to the host, on a thread of its own.
pub(crate) fn send(inner: &Arc<SessionInner>) {
    let session = Arc::clone(inner);
    spawn("oyna-clipboard-send", move || {
        session.pictures.send_from(&Real, |picture| {
            let handle = session.lock_handle();
            let sent = handle.as_ref().is_some_and(|handle| {
                match handle.send_clipboard_picture(picture) {
                    Ok(()) => true,
                    Err(error) => {
                        tracing::warn!(%error, "the clipboard picture was not sent");
                        false
                    }
                }
            });
            tracing::info!(bytes = picture.len(), sent, "clipboard picture to the host");
            sent
        });
    });
}

/// Puts the host's picture on this PC's clipboard, on a thread of its own, and
/// tells the shell.
pub(crate) fn receive(inner: &Arc<SessionInner>, picture: Vec<u8>) {
    let session = Arc::clone(inner);
    spawn("oyna-clipboard-receive", move || {
        if session.pictures.take_into(&Real, &picture) {
            tracing::info!(bytes = picture.len(), "clipboard picture from the host");
            session.clipboard_picture_arrived();
        }
    });
}

impl SharedPictures {
    fn send_from(&self, desk: &impl Desk, send: impl FnOnce(&[u8]) -> bool) {
        // Held throughout, so a picture that arrives meanwhile waits.
        let mut agreed = self.agreed.lock().unwrap_or_else(PoisonError::into_inner);
        let sequence = desk.sequence();
        if agreed.sequence == Some(sequence) {
            return;
        }
        let Some(picture) = desk.read() else {
            return;
        };
        if send(&picture) {
            *agreed = Agreed {
                sequence: Some(sequence),
                picture: Some(fingerprint(&picture)),
            };
        }
    }

    /// `true` when the picture was put on the clipboard.
    fn take_into(&self, desk: &impl Desk, picture: &[u8]) -> bool {
        let mut agreed = self.agreed.lock().unwrap_or_else(PoisonError::into_inner);
        let print = fingerprint(picture);
        // The one this PC sent or got before: what is copied here now is newer.
        if agreed.picture == Some(print) || !desk.write(picture) {
            return false;
        }
        *agreed = Agreed {
            sequence: Some(desk.sequence()),
            picture: Some(print),
        };
        true
    }
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
    {
        tracing::warn!(%error, "no thread for a clipboard picture");
    }
}

fn fingerprint(picture: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    picture.hash(&mut hasher);
    hasher.finish()
}

struct Real;

#[cfg(windows)]
impl Desk for Real {
    fn sequence(&self) -> u64 {
        oyna_windows_host::clipboard::sequence_number()
    }
    fn read(&self) -> Option<Vec<u8>> {
        oyna_windows_host::clipboard_picture::read()
    }
    fn write(&self, picture: &[u8]) -> bool {
        oyna_windows_host::clipboard_picture::write(picture)
    }
}

/// The library only runs on Windows; elsewhere it is built for its tests.
#[cfg(not(windows))]
impl Desk for Real {
    fn sequence(&self) -> u64 {
        0
    }
    fn read(&self) -> Option<Vec<u8>> {
        None
    }
    fn write(&self, _picture: &[u8]) -> bool {
        false
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Pretend {
        picture: RefCell<Option<Vec<u8>>>,
        sequence: Cell<u64>,
    }

    impl Pretend {
        fn copy(&self, picture: Option<&[u8]>) {
            *self.picture.borrow_mut() = picture.map(<[u8]>::to_vec);
            self.sequence.set(self.sequence.get() + 1);
        }
    }

    impl Desk for Pretend {
        fn sequence(&self) -> u64 {
            self.sequence.get()
        }
        fn read(&self) -> Option<Vec<u8>> {
            self.picture.borrow().clone()
        }
        fn write(&self, picture: &[u8]) -> bool {
            self.copy(Some(picture));
            true
        }
    }

    fn sent(shared: &SharedPictures, desk: &Pretend) -> Option<Vec<u8>> {
        let mut out = None;
        shared.send_from(desk, |picture| {
            out = Some(picture.to_vec());
            true
        });
        out
    }

    #[test]
    fn a_picture_goes_once_and_does_not_come_back() {
        let (shared, desk) = (SharedPictures::default(), Pretend::default());
        assert_eq!(sent(&shared, &desk), None);
        desk.copy(Some(b"mine"));
        assert_eq!(sent(&shared, &desk).as_deref(), Some(b"mine".as_slice()));
        assert_eq!(sent(&shared, &desk), None);
        // Something new is copied here; the host still has the old one.
        desk.copy(Some(b"newer"));
        assert!(!shared.take_into(&desk, b"mine"));
        assert_eq!(desk.read().as_deref(), Some(b"newer".as_slice()));
    }

    #[test]
    fn a_picture_from_the_host_is_not_sent_back() {
        let (shared, desk) = (SharedPictures::default(), Pretend::default());
        assert!(shared.take_into(&desk, b"theirs"));
        assert_eq!(desk.read().as_deref(), Some(b"theirs".as_slice()));
        assert_eq!(sent(&shared, &desk), None);
        desk.copy(Some(b"mine"));
        assert!(sent(&shared, &desk).is_some());
    }

    #[test]
    fn a_picture_that_could_not_be_sent_is_tried_again() {
        let (shared, desk) = (SharedPictures::default(), Pretend::default());
        desk.copy(Some(b"mine"));
        shared.send_from(&desk, |_| false);
        assert!(sent(&shared, &desk).is_some());
    }

    #[test]
    fn nothing_is_taken_until_the_shell_asks() {
        let shared = SharedPictures::default();
        assert!(!shared.wanted());
        shared.want();
        assert!(shared.wanted());
    }
}
