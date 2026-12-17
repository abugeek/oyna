//! The two `NSPasteboard` calls that name an extern static.
//!
//! `NSPasteboardTypeString` is declared in an `extern "C"` block by the
//! bindings, so reading it is `unsafe`; everything else about the pasteboard is
//! a safe method call. Keeping the two reads here means `clipboard.rs` stays
//! safe Rust, as the plan asks.
#![allow(unsafe_code)]

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;

/// The pasteboard's text, if it holds any.
#[must_use]
pub fn read_text() -> Option<String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    // SAFETY: `NSPasteboardTypeString` is an immutable `NSString` static that
    // the framework owns for the life of the process.
    let string = pasteboard.stringForType(unsafe { NSPasteboardTypeString })?;
    Some(string.to_string())
}

/// Replaces the pasteboard's text; `false` when the pasteboard refused.
pub fn write_text(text: &str) -> bool {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: as in `read_text`; the static is immutable and process-lifetime.
    pasteboard.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString })
}

/// The pasteboard's change count; it moves on every copy in any app.
#[must_use]
pub fn change_count() -> u64 {
    let count = NSPasteboard::generalPasteboard().changeCount();
    u64::try_from(count).unwrap_or_default()
}
