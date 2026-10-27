//! Native Windows text clipboard bridge for the OPV1 host.
//!
//! The clipboard is opened only for the duration of a read or write. All
//! operations retry briefly because another process can hold the clipboard
//! open while the user copies text.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

const CLIPBOARD_LIMIT: usize = 65_536;
const OPEN_ATTEMPTS: usize = 8;

pub fn read_text() -> Option<String> {
    if !retry_open() {
        return None;
    }
    let result = unsafe {
        let format = u32::from(CF_UNICODETEXT);
        if IsClipboardFormatAvailable(format) == 0 {
            None
        } else {
            read_locked(format)
        }
    };
    unsafe { CloseClipboard() };
    result
}

pub fn write_text(text: &str) -> bool {
    let truncated: String = text
        .chars()
        .take_while({
            let mut total = 0usize;
            move |ch| {
                total += ch.len_utf8();
                total <= CLIPBOARD_LIMIT
            }
        })
        .collect();
    let mut wide: Vec<u16> = truncated.encode_utf16().collect();
    wide.push(0);
    if !retry_open() {
        return false;
    }
    let result = unsafe { write_locked(&wide) };
    unsafe { CloseClipboard() };
    result
}

unsafe fn read_locked(format: u32) -> Option<String> {
    let handle: HANDLE = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return None;
    }
    let size = unsafe { GlobalSize(handle) };
    if size < 2 {
        return None;
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        return None;
    }
    let units = size / 2;
    // SAFETY: GlobalLock returned a readable buffer of `GlobalSize` bytes;
    // the clipboard stores CF_UNICODETEXT as a NUL-terminated UTF-16 string.
    let wide = unsafe { std::slice::from_raw_parts(pointer.cast::<u16>(), units) };
    let length = wide
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(wide.len());
    let text = String::from_utf16_lossy(&wide[..length]);
    unsafe { GlobalUnlock(handle) };
    Some(text)
}

unsafe fn write_locked(wide: &[u16]) -> bool {
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    let bytes = wide.len().saturating_mul(std::mem::size_of::<u16>());
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if handle.is_null() {
        return false;
    }
    let pointer = unsafe { GlobalLock(handle) };
    if pointer.is_null() {
        // Nothing else owns the block yet, so free it before returning.
        // SAFETY: `handle` is the block allocated above and has not been
        // handed to the clipboard.
        unsafe {
            GlobalFree(handle);
        }
        return false;
    }
    // SAFETY: `handle` is a moveable global block of `bytes`; `wide` contains
    // exactly that many bytes, including the trailing NUL.
    unsafe {
        std::ptr::copy_nonoverlapping(wide.as_ptr(), pointer.cast::<u16>(), wide.len());
        GlobalUnlock(handle);
        if SetClipboardData(u32::from(CF_UNICODETEXT), handle).is_null() {
            // On failure the clipboard did not take ownership, so we still
            // own the handle and must free it.
            GlobalFree(handle);
            return false;
        }
    }
    // On success the clipboard owns `handle`; freeing it here would be a
    // use-after-free when another application reads the clipboard.
    true
}

fn retry_open() -> bool {
    for attempt in 0..OPEN_ATTEMPTS {
        // SAFETY: A null owner opens the clipboard for the current task.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            return true;
        }
        if attempt + 1 < OPEN_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    false
}
