//! The Mac clipboard, behind the engine's [`Clipboard`] trait.
//!
//! Text is `NSPasteboardTypeString` with the 64 KB cap the protocol enforces;
//! pictures are PNG or JPEG files up to its 4 MB. The engine asks synchronously
//! from the session task; `NSPasteboard` talks to the pasteboard server and
//! does not need the app's main run loop, which a command-line host does not
//! have.
//!
//! The calls that mention an extern static live in [`crate::ffi_clipboard`].

use oyna_host_engine::Clipboard;

/// The native clipboard, text and pictures.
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

    fn carries_pictures(&self) -> bool {
        true
    }

    fn read_picture(&self) -> Option<Vec<u8>> {
        crate::ffi_clipboard::read_picture()
    }

    fn write_picture(&self, picture: &[u8]) -> bool {
        crate::ffi_clipboard::write_picture(picture)
    }
}
