//! This device's identity and trust store.
//!
//! The WinUI app is a device of its own, separate from the Tauri app: the plan
//! gives it `%LOCALAPPDATA%\Oyna\device`, sealed by DPAPI. The identity is
//! what makes `Auth::Device`, one-off access and the long-code upgrade
//! possible; without it only plain and pinned-code sessions work.
//!
//! `DeviceRuntime::open_windows` exists only on Windows. This module still
//! compiles everywhere: off Windows the open call reports
//! [`crate::OYNA_ERROR_NOT_AVAILABLE`], which is what the macOS test run
//! asserts.

use std::ffi::c_char;
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use oyna_device::DeviceRuntime;

use crate::strings::{fail_message, read_string};
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_OK};

/// The longest directory or device name the app may pass.
const MAX_PATH_BYTES: usize = 32_768;
/// The longest device name the host will see.
const MAX_NAME_BYTES: usize = 255;

/// The open identity. Opaque to C#.
pub struct OynaIdentity {
    pub(crate) runtime: Arc<DeviceRuntime>,
}

impl std::fmt::Debug for OynaIdentity {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaIdentity")
            .field("name", &self.runtime.name())
            .finish_non_exhaustive()
    }
}

/// Open or create this device's identity under `data_dir`.
///
/// On success writes the handle to `out_identity` and returns `OYNA_OK`. On
/// failure writes `null` and returns an error code; `oyna_last_error_message`
/// says why. Opening is idempotent: a second process must not do it
/// concurrently, which is what the app's single-instance mutex prevents.
///
/// # Safety
///
/// `data_dir` and `device_name` must be NUL-terminated UTF-8 strings.
/// `out_identity` must point to a writable pointer-sized slot.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_open(
    data_dir: *const c_char,
    device_name: *const c_char,
    out_identity: *mut *mut OynaIdentity,
) -> i32 {
    if out_identity.is_null() {
        // No way to report the code; the caller still gets the message.
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "out_identity is required");
    }
    // SAFETY: `out_identity` is a writable slot per this function's contract.
    unsafe { *out_identity = ptr::null_mut() };

    // SAFETY: `data_dir` is null or a NUL-terminated string per the contract.
    let directory = match unsafe { read_string(data_dir, MAX_PATH_BYTES, "data_dir") } {
        Ok(value) if !value.trim().is_empty() => value,
        Ok(_) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "data_dir must not be empty");
        }
        Err(message) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message);
        }
    };
    // SAFETY: `device_name` is null or a NUL-terminated string per the contract.
    let name = match unsafe { read_string(device_name, MAX_NAME_BYTES, "device_name") } {
        Ok(value) if !value.trim().is_empty() => value,
        Ok(_) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "device_name must not be empty");
        }
        Err(message) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message);
        }
    };

    match open_identity(Path::new(&directory), &name) {
        Ok(identity) => {
            // SAFETY: `out_identity` is a writable slot per the contract.
            unsafe { *out_identity = Box::into_raw(Box::new(identity)) };
            OYNA_OK
        }
        Err((code, message)) => fail_message(code, &message),
    }
}

/// Free an identity handle. Safe to call with null.
///
/// A session that is still connecting holds its own `Arc` to the runtime, so
/// freeing the handle does not pull the identity out from under it. Free it
/// after the last session that needs it.
///
/// # Safety
///
/// `identity` must be null or a pointer returned by [`oyna_identity_open`]
/// that has not been freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_free(identity: *mut OynaIdentity) {
    if identity.is_null() {
        return;
    }
    // SAFETY: non-null and produced by `Box::into_raw` in open, not yet freed.
    drop(unsafe { Box::from_raw(identity) });
}

#[cfg(windows)]
fn open_identity(directory: &Path, name: &str) -> Result<OynaIdentity, (i32, String)> {
    DeviceRuntime::open_windows(directory, name)
        .map(|runtime| OynaIdentity {
            runtime: Arc::new(runtime),
        })
        .map_err(|error| {
            (
                crate::OYNA_ERROR_INTERNAL,
                format!("could not open the device identity: {error}"),
            )
        })
}

#[cfg(not(windows))]
fn open_identity(_directory: &Path, _name: &str) -> Result<OynaIdentity, (i32, String)> {
    Err((
        crate::OYNA_ERROR_NOT_AVAILABLE,
        "the device identity needs the Windows DPAPI key store; this build is not for Windows"
            .to_owned(),
    ))
}
