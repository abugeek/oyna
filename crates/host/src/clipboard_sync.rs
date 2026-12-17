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
//! Only text is synced, up to the protocol's 64 KiB, and an empty clipboard
//! (or one holding only a picture) is never sent, so copying an image on the
//! host does not wipe the phone's clipboard.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use crate::backend::Clipboard;

/// How often the system's change counter is read.
pub const COUNTER_POLL: Duration = Duration::from_millis(300);
/// How often the text itself is read on a platform without a counter.
pub const TEXT_POLL: Duration = Duration::from_secs(1);

/// One session's sync state.
#[derive(Debug, Default)]
pub struct ClipboardSync {
    enabled: bool,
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

    /// Turns sync on or off; on returns the text to send right away.
    ///
    /// Turning it on sends the host's clipboard as it is now (when it holds
    /// text), which is what makes "copy on the Mac, open the phone, paste"
    /// work even when the copy came before the connection.
    pub fn set_enabled(&mut self, enabled: bool, clipboard: &dyn Clipboard) -> Option<String> {
        if !enabled {
            self.enabled = false;
            return None;
        }
        let was_enabled = self.enabled;
        self.enabled = true;
        self.last_count = clipboard.change_count();
        self.last_poll = None;
        if was_enabled {
            return None;
        }
        let text = clipboard.read_text().filter(|text| !text.is_empty())?;
        self.remember(&text);
        Some(text)
    }

    /// Records text exchanged with the viewer, so it is not sent back.
    pub fn remember(&mut self, text: &str) {
        self.last_text = Some(fingerprint(text));
    }

    /// Checks the clipboard; returns new text to send, if any.
    ///
    /// Call it on any tick; it reads the system no more often than
    /// [`COUNTER_POLL`] (or [`TEXT_POLL`] without a counter).
    pub fn poll(&mut self, clipboard: &dyn Clipboard, now: Instant) -> Option<String> {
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
        let text = clipboard.read_text().filter(|text| !text.is_empty())?;
        let print = fingerprint(&text);
        if self.last_text == Some(print) {
            return None;
        }
        self.last_text = Some(print);
        Some(text)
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
        assert_eq!(sync.set_enabled(true, &clipboard), Some("hello".into()));
        // Turning it on again is not a second copy.
        assert_eq!(sync.set_enabled(true, &clipboard), None);
        let later = Instant::now() + Duration::from_secs(1);
        assert_eq!(sync.poll(&clipboard, later), None);
    }

    #[test]
    fn an_empty_clipboard_is_never_sent() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        assert_eq!(sync.set_enabled(true, &clipboard), None);
        clipboard.copy("");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
    }

    #[test]
    fn a_new_copy_is_sent_once() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, &clipboard);
        let start = Instant::now();
        clipboard.copy("one");
        assert_eq!(sync.poll(&clipboard, start), Some("one".into()));
        let reads = clipboard.reads();
        // Same counter: the text is not even read.
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(clipboard.reads(), reads);
        clipboard.copy("two");
        // Too soon after the last look.
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(
            sync.poll(&clipboard, start + COUNTER_POLL * 2),
            Some("two".into())
        );
    }

    #[test]
    fn text_from_the_viewer_does_not_bounce_back() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, &clipboard);
        // The engine writes the viewer's text and remembers it.
        assert!(clipboard.write_text("from the phone"));
        sync.remember("from the phone");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
    }

    #[test]
    fn without_a_counter_the_text_is_compared_once_a_second() {
        let clipboard = FakeClipboard::default();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, &clipboard);
        let start = Instant::now();
        clipboard.copy("a");
        assert_eq!(sync.poll(&clipboard, start), Some("a".into()));
        clipboard.copy("b");
        assert_eq!(sync.poll(&clipboard, start + COUNTER_POLL), None);
        assert_eq!(sync.poll(&clipboard, start + TEXT_POLL), Some("b".into()));
        assert_eq!(sync.poll(&clipboard, start + TEXT_POLL * 2), None);
    }

    #[test]
    fn turning_sync_off_stops_the_watch() {
        let clipboard = FakeClipboard::counted();
        let mut sync = ClipboardSync::new();
        sync.set_enabled(true, &clipboard);
        assert_eq!(sync.set_enabled(false, &clipboard), None);
        clipboard.copy("later");
        assert_eq!(sync.poll(&clipboard, Instant::now()), None);
        assert!(!sync.enabled());
    }
}
