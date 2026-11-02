//! Null-handle guards for the file-drop calls.
//!
//! The transfer itself is exercised end to end in `oyna-viewer`; here we only
//! pin the contract the C# wrapper relies on when it is called at the wrong
//! time (no session, no transfer).

// The crate permits `unsafe` only at the FFI boundary; calling that boundary is
// exactly what this test file does.
#![allow(unsafe_code)]

use std::ptr;

use oyna_win_ffi::{
    OYNA_ERROR_INVALID_ARGUMENT, OynaFileProgress, oyna_session_cancel_files,
    oyna_session_file_detail, oyna_session_file_progress, oyna_session_send_files,
};

#[test]
fn file_calls_reject_a_null_session() {
    // SAFETY: a null session and a null path array are explicitly allowed and
    // take the error path; nothing is dereferenced.
    let sent = unsafe { oyna_session_send_files(ptr::null_mut(), ptr::null(), 0) };
    assert_eq!(sent, OYNA_ERROR_INVALID_ARGUMENT);

    let mut progress = OynaFileProgress::default();
    // SAFETY: a null session is allowed; `progress` is writable.
    let polled = unsafe { oyna_session_file_progress(ptr::null(), &raw mut progress) };
    assert_eq!(polled, -1);

    // SAFETY: a null session is allowed.
    let detail = unsafe { oyna_session_file_detail(ptr::null()) };
    assert!(detail.is_null());

    // SAFETY: a null session is allowed.
    let cancelled = unsafe { oyna_session_cancel_files(ptr::null_mut()) };
    assert_eq!(cancelled, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn a_null_progress_pointer_is_rejected_without_writing() {
    // The session check fires first here; the point is that neither null is
    // dereferenced.
    // SAFETY: null session and null output, both allowed and checked.
    let polled = unsafe { oyna_session_file_progress(ptr::null(), ptr::null_mut()) };
    assert_eq!(polled, -1);
}
