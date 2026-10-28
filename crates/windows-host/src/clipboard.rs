//! Native Windows text clipboard bridge for the OPV1 host.
//!
//! The clipboard is opened only for the duration of a read or write. All
//! operations retry briefly because another process can hold the clipboard
//! open while the user copies text.

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HANDLE};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

const CLIPBOARD_LIMIT: usize = 65_536;
const OPEN_ATTEMPTS: usize = 8;

pub fn read_text() -> Option<String> {
    if !retry_open() {
        return None;
    }
    // SAFETY: `retry_open` opened the clipboard for this thread, and each call
    // uses the documented CF_UNICODETEXT format.
    let result = unsafe {
        let format = u32::from(CF_UNICODETEXT);
        if IsClipboardFormatAvailable(format) == 0 {
            None
        } else {
            read_locked(format)
        }
    };
    // SAFETY: closes the clipboard opened by `retry_open` above.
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
    // SAFETY: `retry_open` opened the clipboard and `wide` is a NUL-terminated
    // UTF-16 buffer that outlives the call.
    let result = unsafe { write_locked(&wide) };
    // SAFETY: closes the clipboard opened by `retry_open` above.
    unsafe { CloseClipboard() };
    result
}

// SAFETY: the caller has opened the clipboard and `format` is a clipboard
// format registered for the current contents.
unsafe fn read_locked(format: u32) -> Option<String> {
    // SAFETY: the clipboard is open and the format was checked as available.
    let handle: HANDLE = unsafe { GetClipboardData(format) };
    if handle.is_null() {
        return None;
    }
    // SAFETY: `handle` is a live clipboard memory handle.
    let size = unsafe { GlobalSize(handle) };
    if size < 2 {
        return None;
    }
    // SAFETY: `handle` is the live clipboard block returned above.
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
    // SAFETY: matches the GlobalLock above; the slice is no longer used.
    unsafe { GlobalUnlock(handle) };
    Some(text)
}

// SAFETY: the caller has opened the clipboard for this thread and `wide` is a
// NUL-terminated UTF-16 buffer that remains valid for the call.
unsafe fn write_locked(wide: &[u16]) -> bool {
    // SAFETY: the clipboard is open on this thread.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    let bytes = wide.len().saturating_mul(std::mem::size_of::<u16>());
    // SAFETY: `bytes` is the exact size of `wide`; GMEM_MOVEABLE is required
    // for SetClipboardData.
    let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: `handle` is the live block allocated above.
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
