//! C string and error-code plumbing shared by the exported functions.
//!
//! The header promises that a failing call sets a message that
//! `oyna_last_error_message` returns until the next call on the same thread.
//! A thread-local `CString` is enough: the C# side asks for the message
//! immediately after a failure, on the thread that made the call.

use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char, c_void};

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

/// Record why the last call on this thread failed.
pub(crate) fn set_last_error(message: &str) {
    let sanitized = message.replace('\0', " ");
    LAST_ERROR.with(|slot| {
        // A NUL cannot survive the replacement above, so failure here means
        // allocation failed; keep the previous message then.
        if let Ok(value) = CString::new(sanitized) {
            *slot.borrow_mut() = value;
        }
    });
}

/// Report a failure on a path that has no `out_error` slot to write.
pub(crate) fn fail_message(code: i32, message: &str) -> i32 {
    // SAFETY: a null `out_error` is explicitly allowed; `fail` only writes
    // when it is non-null.
    unsafe { fail(code, message, std::ptr::null_mut()) }
}

/// A `CString` for a borrowed string, with embedded NULs removed.
pub(crate) fn c_string(value: &str) -> CString {
    CString::new(value.replace('\0', " ")).unwrap_or_default()
}

/// Turn the integer form of a caller's `user_data` back into a pointer.
pub(crate) fn user_data(value: usize) -> *mut c_void {
    std::ptr::with_exposed_provenance_mut(value)
}

/// A pointer to the last failure message on this thread.
pub(crate) fn last_error_pointer() -> *const c_char {
    LAST_ERROR.with(|slot| slot.borrow().as_ptr())
}

/// Read a UTF-8 C string of at most `limit` bytes.
///
/// # Safety
///
/// `pointer` must be null or point to a NUL-terminated byte string that stays
/// valid for the duration of the call.
pub(crate) unsafe fn read_string(
    pointer: *const c_char,
    limit: usize,
    field: &str,
) -> Result<String, String> {
    if pointer.is_null() {
        return Err(format!("{field} is required"));
    }
    // SAFETY: the caller guarantees a NUL-terminated string for this call.
    let bytes = unsafe { CStr::from_ptr(pointer) }.to_bytes();
    if bytes.len() > limit {
        return Err(format!("{field} is longer than {limit} bytes"));
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| format!("{field} is not UTF-8"))
}

/// Report a failure: set the thread-local message and, when the caller passed
/// one, the `out_error` code.
///
/// # Safety
///
/// `out_error` must be null or point to a writable `i32` for the duration of
/// the call.
pub(crate) unsafe fn fail(code: i32, message: &str, out_error: *mut i32) -> i32 {
    set_last_error(message);
    if !out_error.is_null() {
        // SAFETY: the header documents `out_error` as a writable i32 or null.
        unsafe { *out_error = code };
    }
    code
}
