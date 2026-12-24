#![no_main]

//! The header of a clipboard picture (`crates/protocol/src/clipboard_picture.rs`).
//!
//! Type 51 carries a PNG or JPEG file from another device, and a system decoder
//! unpacks it afterwards. The size the file claims has to be read, and refused
//! when it is too big, without panicking or walking off the end.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::{CLIPBOARD_PICTURE_MAX_PIXELS, clipboard_picture_info};

fuzz_target!(|data: &[u8]| {
    for magic in [
        &b""[..],
        b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR",
        b"\xff\xd8\xff",
    ] {
        let picture = [magic, data].concat();
        if let Some(info) = clipboard_picture_info(&picture) {
            assert!(u64::from(info.width) * u64::from(info.height) <= CLIPBOARD_PICTURE_MAX_PIXELS);
        }
    }
});
