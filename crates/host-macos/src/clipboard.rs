//! The Mac text clipboard, behind the engine's [`Clipboard`] trait.
//!
//! Text only, as the Swift host's `HostClipboard`: `NSPasteboardTypeString`,
//! and the same 64 KB cap the protocol enforces. The engine asks synchronously
//! from the session task; `NSPasteboard` talks to the pasteboard server and
//! does not need the app's main run loop, which a command-line host does not
//! have.
//!
//! The two calls that mention an extern static live in [`crate::ffi_clipboard`].

use oyna_host_engine::Clipboard;

/// The native text clipboard.
#[derive(Debug, Clone, Copy, Default)]
pub struct MacClipboard;

impl Clipboard for MacClipboard {
    fn read_text(&self) -> Option<String> {
        crate::ffi_clipboard::read_text()
    }

    fn write_text(&self, text: &str) -> bool {
        crate::ffi_clipboard::write_text(text)
    }

    fn change_count(&self) -> Option<u64> {
        Some(crate::ffi_clipboard::change_count())
    }
}
