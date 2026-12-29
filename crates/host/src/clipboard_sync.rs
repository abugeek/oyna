//! Automatic clipboard sync with one paired viewer (`CONTROL_CLIPBOARD_SYNC`).
//!
//! The manual clipboard (`CONTROL_CLIPBOARD_READ` and a viewer's clipboard
//! packet) stays as it was. Sync adds one thing: while a viewer has it on, the
//! host watches its own clipboard and sends the text each time it changes, so a
//! copy on this computer is ready to paste on the phone without a tap.
//!
//! Two rules keep it calm:
//!
//! - Each side remembers the text it last exchanged, sent or received, and
//!   never sends that text again. A viewer's text written here moves the
//!   system's change counter, the watcher reads it back, sees the same text and
//!   stays quiet, so nothing bounces.
//! - When sync is turned on, the host sends what is on its clipboard now and
//!   the viewer does not send its own. With both sending at once each side
//!   would overwrite the other and the two clipboards would swap.
//!
//! Text comes first: a copy that holds both (a cell in a spreadsheet, a file in
//! Finder) goes over as text, up to the protocol's 64 KiB. A copy with only a
//! picture is announced as [`ClipboardNews::Picture`] when the viewer takes
//! pictures; reading it is slow, so [`crate::clipboard_pictures`] does that
//! away from the session's loop. An empty clipboard is never sent.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use crate::backend::Clipboard;

/// How often the system's change counter is read.
pub const COUNTER_POLL: Duration = Duration::from_millis(300);
/// How often the text itself is read on a platform without a counter.
pub const TEXT_POLL: Duration = Duration::from_secs(1);

/// What changed on the host's clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardNews {
    /// New text, ready to send.
    Text(String),
    /// No text, but there may be a picture: go and look.
    Picture,
}

/// One session's sync state.
#[derive(Debug, Default)]
pub struct ClipboardSync {
    enabled: bool,
    pictures: bool,
    last_count: Option<u64>,
    last_text: Option<u64>,
    last_poll: Option<Instant>,
}

impl ClipboardSync {
    /// Sync off.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the viewer has sync on.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turns sync on or off; on returns what to send right away.
    ///
    /// Turning it on sends the host's clipboard as it is now (when it holds
    /// text), which is what makes "copy on the Mac, open the phone, paste"
    /// work even when the copy came before the connection. `pictures` is
    /// whether the viewer takes them.
    pub fn set_enabled(
        &mut self,
        enabled: bool,
        pictures: bool,
        clipboard: &dyn Clipboard,
    ) -> Option<ClipboardNews> {
        if !enabled {
            self.enabled = false;
            return None;
        }
        let was_enabled = self.enabled;
        self.enabled = true;
        self.pictures = pictures && clipboard.carries_pictures();
        self.last_count = clipboard.change_count();
        self.last_poll = None;
        if was_enabled {
            return None;
        }
        self.look(clipboard)
    }

    /// Records text exchanged with the viewer, so it is not sent back.
    pub fn remember(&mut self, text: &str) {
        self.last_text = Some(fingerprint(text));
    }

    /// Something other than text was exchanged with the viewer, so the last
    /// text is no longer what the other clipboard holds.
    pub fn forget_text(&mut self) {
        self.last_text = None;
    }

    /// Checks the clipboard; returns what is new on it, if anything.
    ///
    /// Call it on any tick; it reads the system no more often than
    /// [`COUNTER_POLL`] (or [`TEXT_POLL`] without a counter).
    pub fn poll(&mut self, clipboard: &dyn Clipboard, now: Instant) -> Option<ClipboardNews> {
        if !self.enabled {
            return None;
        }
        let count = clipboard.change_count();
        let interval = if count.is_some() {
            COUNTER_POLL
        } else {
            TEXT_POLL
        };
        if self
            .last_poll
            .is_some_and(|last| now.saturating_duration_since(last) < interval)
        {
            return None;
        }
        self.last_poll = Some(now);
        if let Some(count) = count {
            if self.last_count == Some(count) {
                return None;
            }
            self.last_count = Some(count);
        }
        self.look(clipboard)
    }

    fn look(&mut self, clipboard: &dyn Clipboard) -> Option<ClipboardNews> {
        let Some(text) = clipboard.read_text().filter(|text| !text.is_empty()) else {
            // Without a counter this would announce the same picture on every
            // look.
            return (self.pictures && self.last_count.is_some()).then(|| {
                self.last_text = None;
                ClipboardNews::Picture
            });
        };
        let print = fingerprint(&text);
        if self.last_text == Some(print) {
            return None;
        }
        self.last_text = Some(print);
        Some(ClipboardNews::Text(text))
    }
}

fn fingerprint(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct FakeClipboard {
        text: Mutex<Option<String>>,
        count: Mutex<u64>,
        counted: bool,
        reads: Mutex<u32>,
        pictures: bool,
    }

    #[allow(clippy::unnecessary_wraps)]
    fn text(text: &str) -> Option<ClipboardNews> {
        Some(ClipboardNews::Text(text.to_owned()))
    }

    impl FakeClipboard {
        fn counted() -> Self {
            Self {
                counted: true,
                ..Self::default()
            }
        }
        fn copy(&self, text: &str) {
            *self.text.lock().unwrap() = Some(text.to_owned());
            *self.count.lock().unwrap() += 1;
        }
        fn copy_picture(&self) {
            *self.text.lock().unwrap() = None;
            *self.count.lock().unwrap() += 1;
        }
        fn reads(&self) -> u32 {
            *self.reads.lock().unwrap()
        }
    }

    impl Clipboard for FakeClipboard {
        fn read_text(&self) -> Option<String> {
            *self.reads.lock().unwrap() += 1;
            self.text.lock().unwrap().clone()
        }
        fn write_text(&self, text: &str) -> bool {
            self.copy(text);
            true
        }
        fn change_count(&self) -> Option<u64> {
            self.counted.then(|| *self.count.lock().unwrap())
        }
        fn carries_pictures(&self) -> bool {
            self.pictures
        }
    }

    #[test]
    fn nothing_is_sent_while_sync_is_off() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        clipboard.copy("secret");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
        assert_eq!(clipboard.reads(), 0);
    }

    #[test]
    fn turning_sync_on_sends_what_is_there_now() {
        let clipboard = FakeClipboard::counted();
        clipboard.copy("hello");
        let mut sync = ClipboardSync::new();
        assert_eq!(sync.set_enabled(true, true, &clipboard), text("hello"));
        // Turning it on again is not a second copy.
        assert_eq!(sync.set_enabled(true, true, &clipboard), None);
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(sync.poll(&clipboard, later), None);
    }

    #[test]
    fn an_empty_clipboard_is_never_sent() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        assert_eq!(sync.set_enabled(true, true, &clipboard), None);
        clipboard.copy("");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
    }

    #[test]
    fn a_new_copy_is_sent_once() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, true, &clipboard);
        let start = Instant::now();
        clipboard.copy("one");
        assert_eq!(sync.poll(&clipboard, start), text("one"));
        let reads = clipboard.reads();
        // Same counter: the text is not even read.
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(clipboard.reads(), reads);
        clipboard.copy("two");
        // Too soon after the last look.
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL * 2), text("two"));
    }

    #[test]
    fn text_from_the_viewer_does_not_bounce_back() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, true, &clipboard);
        // The engine writes the viewer's text and remembers it.
        assert!(clipboard.write_text("from the phone"));
        sync.remember("from the phone");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
    }

    #[test]
    fn without_a_counter_the_text_is_compared_once_a_second() {
        let clipboard = FakeClipboard::default();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, true, &clipboard);
        let start = Instant::now();
        clipboard.copy("a");
        assert_eq!(sync.poll(&clipboard, start), text("a"));
        clipboard.copy("b");
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(sync.poll(&clipboard, start + TEXT_POLL), text("b"));
        assert_eq!(sync.poll(&clipboard, start + TEXT_POLL * 2), None);
    }

    #[test]
    fn turning_sync_off_stops_the_watch() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, true, &clipboard);
        assert_eq!(sync.set_enabled(false, true, &clipboard), None);
        clipboard.copy("later");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
        assert!(!sync.enabled());
    }

    #[test]
    fn a_picture_is_announced_once_and_only_to_a_viewer_that_takes_them() {
        let clipboard = FakeClipboard {
            pictures: true,
            ..FakeClipboard::counted()
        };
        clipboard.copy_picture();
        let start = Instant::now();

        let mut old = ClipboardSync::new();
        assert_eq!(old.set_enabled(true, false, &clipboard), None);
        clipboard.copy_picture();
        assert_eq!(old.poll(&clipboard, start), None);

        let mut sync = ClipboardSync::new();
        assert_eq!(
            sync.set_enabled(true, true, &clipboard),
            Some(ClipboardNews::Picture)
        );
        assert_eq!(sync.poll(&clipboard, start), None);
        clipboard.copy_picture();
        assert_eq!(
            sync.poll(&clipboard, start + COUNTER_POLL),
            Some(ClipboardNews::Picture)
        );
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL * 2), None);
    }

    #[test]
    fn the_same_text_goes_again_after_a_picture_took_its_place() {
        let clipboard = FakeClipboard {
            pictures: true,
            ..FakeClipboard::counted()
        };
        clipboard.copy("a");
        let mut sync = ClipboardSync::new();
        assert_eq!(sync.set_enabled(true, true, &clipboard), text("a"));
        let start = Instant::now();
        clipboard.copy_picture();
        assert_eq!(sync.poll(&clipboard, start), Some(ClipboardNews::Picture));
        clipboard.copy("a");
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), text("a"));
        // And after the viewer's own picture landed here.
        sync.forget_text();
        clipboard.copy("a");
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL * 2), text("a"));
    }

    #[test]
    fn a_host_without_picture_support_never_announces_one() {
        let clipboard = FakeClipboard::counted();
        clipboard.copy_picture();
        let mut sync = ClipboardSync::new();
        assert_eq!(sync.set_enabled(true, true, &clipboard), None);
    }
}
