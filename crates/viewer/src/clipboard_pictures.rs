//! Pictures between this computer's clipboard and the one a session shows.
//!
//! A shell says when to send what was copied here and when a picture from the
//! host arrived; this remembers what the two clipboards last agreed on, so a
//! picture goes over once and never bounces back.
//!
//! Reading and writing a picture takes a moment (it is encoded or decoded), so
//! call these from a thread that may wait. One picture is handled at a time.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

/// The clipboard pictures come from and go to: the real one, or a pretend one
/// in tests.
pub trait PictureDesk {
    /// A number the system changes on every copy.
    fn sequence(&self) -> u64;
    /// The picture as a PNG or JPEG file small enough to send.
    fn read(&self) -> Option<Vec<u8>>;
    /// Replaces the clipboard with a picture; `false` when it could not.
    fn write(&self, picture: &[u8]) -> bool;
}

/// What this computer and the host last agreed on.
#[derive(Debug, Default, Clone, Copy)]
struct Agreed {
    /// The clipboard's sequence number when the two last held the same picture.
    sequence: Option<u64>,
    /// That picture.
    picture: Option<u64>,
}

/// One session's side of the clipboard.
#[derive(Debug, Default)]
pub struct SharedPictures {
    /// The shell shares its clipboard with this host. Until it says so, a
    /// picture the host sends is not taken.
    wanted: AtomicBool,
    agreed: Mutex<Agreed>,
}

impl SharedPictures {
    /// The shell shares its clipboard with this host from now on.
    pub fn want(&self) {
        self.wanted.store(true, Ordering::Release);
    }

    /// Whether [`SharedPictures::want`] was called.
    #[must_use]
    pub fn wanted(&self) -> bool {
        self.wanted.load(Ordering::Acquire)
    }

    /// Text was copied or exchanged since, so the last picture is gone from
    /// both clipboards and is news again if it comes back.
    pub fn forget(&self) {
        *self.agreed.lock().unwrap_or_else(PoisonError::into_inner) = Agreed::default();
    }

    /// Hands this computer's picture to `send`, unless the host has it.
    /// `send` returns whether it went.
    pub fn send_from(&self, desk: &impl PictureDesk, send: impl FnOnce(&[u8]) -> bool) {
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

    /// Puts the host's picture on this computer's clipboard. `true` when it is
    /// there now and was not before.
    pub fn take_into(&self, desk: &impl PictureDesk, picture: &[u8]) -> bool {
        let mut agreed = self.agreed.lock().unwrap_or_else(PoisonError::into_inner);
        let print = fingerprint(picture);
        // The one sent or taken before: what is copied here now is newer.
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

fn fingerprint(picture: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    picture.hash(&mut hasher);
    hasher.finish()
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

    impl PictureDesk for Pretend {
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
    fn after_text_the_same_picture_is_news_again() {
        let (shared, desk) = (SharedPictures::default(), Pretend::default());
        assert!(shared.take_into(&desk, b"theirs"));
        shared.forget();
        assert!(shared.take_into(&desk, b"theirs"));
    }

    #[test]
    fn nothing_is_taken_until_the_shell_asks() {
        let shared = SharedPictures::default();
        assert!(!shared.wanted());
        shared.want();
        assert!(shared.wanted());
    }
}
