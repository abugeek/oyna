//! The machine's host name, for logs and for the device record.
//!
//! `ProcessInfo.processInfo.hostName` in the Swift host is `gethostname(2)`, so
//! the Rust host asks the same call. It lives in its own `ffi_*` module rather
//! than `sys.rs` so the capture module keeps owning that file's `unsafe`.
#![allow(unsafe_code)]

use std::ffi::CStr;

/// This machine's host name, or `Mac` when the call fails.
#[must_use]
pub fn hostname() -> String {
    // `HOST_NAME_MAX` is 255 on macOS.
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` is a live, correctly sized array of `c_char` and the
    // length passed is its full size, so `gethostname` writes at most into it
    // and always NUL-terminates on success.
    let status = unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) };
    if status != 0 {
        return "Mac".to_owned();
    }
    // SAFETY: the buffer is NUL-terminated after a successful `gethostname`,
    // and it lives for the whole call.
    let name = unsafe { CStr::from_ptr(buffer.as_ptr().cast()) }
        .to_string_lossy()
        .into_owned();
    if name.is_empty() {
        "Mac".to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostname_is_a_plausible_machine_name() {
        let name = hostname();
        assert_ne!(name, "");
        assert!(!name.contains('\0'));
        assert!(name.len() < 256);
    }
}
