//! The ABI 16 calls refuse a null handle or buffer without writing.

// Calling the FFI boundary is what this file does.
#![allow(unsafe_code)]

use oyna_win_ffi::{OYNA_ERROR_INVALID_ARGUMENT, oyna_host_clear_history, oyna_host_viewer_name};

#[test]
fn the_history_calls_reject_a_null_host() {
    let mut buffer = [7 as std::ffi::c_char; 8];
    // SAFETY: null handles are part of the documented contract.
    unsafe {
        assert_eq!(
            oyna_host_viewer_name(std::ptr::null(), buffer.as_mut_ptr(), buffer.len()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
        assert_eq!(
            oyna_host_clear_history(std::ptr::null()),
            OYNA_ERROR_INVALID_ARGUMENT
        );
    }
    assert!(buffer.iter().all(|byte| *byte == 7));
}
