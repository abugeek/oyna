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

use std::collections::HashMap;
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use oyna_core::{Permissions, TrustError};
use oyna_device::DeviceRuntime;

use crate::strings::{fail_message, read_string};
use crate::{OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_OK};

/// The longest directory or device name the app may pass.
const MAX_PATH_BYTES: usize = 32_768;
/// The longest device name the host will see.
const MAX_NAME_BYTES: usize = 255;

/// One `DeviceRuntime` per data directory, shared by viewer, host, and discovery.
static SHARED_RUNTIMES: OnceLock<Mutex<HashMap<PathBuf, Arc<DeviceRuntime>>>> = OnceLock::new();
/// Most recently opened `DeviceRuntime`, used by discovery to resolve `rid`s.
static LATEST_RUNTIME: OnceLock<Mutex<Option<Arc<DeviceRuntime>>>> = OnceLock::new();

fn runtimes_map() -> MutexGuard<'static, HashMap<PathBuf, Arc<DeviceRuntime>>> {
    SHARED_RUNTIMES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn set_latest_runtime(runtime: &Arc<DeviceRuntime>) {
    let mut latest = LATEST_RUNTIME
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *latest = Some(Arc::clone(runtime));
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn shared_runtime(
    data_dir: &Path,
    device_name: &str,
) -> Result<Arc<DeviceRuntime>, String> {
    shared_runtime_with_code(data_dir, device_name).map_err(|(_, message)| message)
}

pub(crate) fn latest_runtime() -> Option<Arc<DeviceRuntime>> {
    LATEST_RUNTIME
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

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

    match shared_runtime_with_code(Path::new(&directory), &name) {
        Ok(runtime) => {
            let identity = OynaIdentity { runtime };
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

/// How many devices this identity currently trusts.
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `out_count` must point to a writable `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_trusted_count(
    identity: *const c_void,
    out_count: *mut u32,
) -> i32 {
    if identity.is_null() || out_count.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity and out_count are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let count = match identity.runtime.trust().lock() {
        Ok(trust) => trust.devices().len(),
        Err(_) => {
            return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
        }
    };
    // SAFETY: `out_count` was checked non-null and is writable per contract.
    unsafe { *out_count = u32::try_from(count).unwrap_or(u32::MAX) };
    OYNA_OK
}

/// Reads the trusted device at `index`.
///
/// Writes a UTF-8 NUL-terminated name into `name_buf` (up to `name_cap` bytes),
/// the platform byte into `out_platform`, `1` or `0` for control permission into
/// `out_control`, and the 32-byte Ed25519 public key into `key_out`.
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `name_buf` must point to `name_cap` writable bytes (`name_cap >= 1`).
/// `out_platform` and `out_control` must point to writable `u8`s.
/// `key_out` must point to 32 writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_trusted_get(
    identity: *const c_void,
    index: u32,
    name_buf: *mut c_char,
    name_cap: usize,
    out_platform: *mut u8,
    out_control: *mut u8,
    key_out: *mut u8,
) -> i32 {
    if identity.is_null()
        || name_buf.is_null()
        || name_cap == 0
        || out_platform.is_null()
        || out_control.is_null()
        || key_out.is_null()
    {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity, output buffers, and non-zero name_cap are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let devices = match identity.runtime.trust().lock() {
        Ok(trust) => trust.devices(),
        Err(_) => {
            return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
        }
    };
    let Some(device) = devices.get(index as usize) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "trusted device index out of range",
        );
    };
    write_utf8_cstr(&device.name, name_buf, name_cap);
    let can_control = u8::from(device.permissions.contains(Permissions::CONTROL));
    // SAFETY: callers promise writable pointers for `out_platform`, `out_control`,
    // and 32 bytes at `key_out`.
    unsafe {
        *out_platform = device.platform.as_u8();
        *out_control = can_control;
        ptr::copy_nonoverlapping(
            device.public_key.as_ptr(),
            key_out,
            oyna_core::PUBLIC_KEY_LEN,
        );
    }
    OYNA_OK
}

/// Revokes a trusted device by its 32-byte Ed25519 public key.
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `public_key` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_revoke(
    identity: *const c_void,
    public_key: *const u8,
) -> i32 {
    if identity.is_null() || public_key.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity and public_key are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let mut key = [0u8; oyna_core::PUBLIC_KEY_LEN];
    // SAFETY: `public_key` was checked non-null and points to 32 readable bytes per contract.
    unsafe {
        ptr::copy_nonoverlapping(public_key, key.as_mut_ptr(), oyna_core::PUBLIC_KEY_LEN);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let Ok(mut trust) = identity.runtime.trust().lock() else {
        return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
    };
    match trust.revoke(&key, identity.runtime.identity(), now) {
        Ok(_) => {
            tracing::info!("revoked trusted device");
            OYNA_OK
        }
        Err(TrustError::RoomDevice) => match trust.forget_room_device(&key) {
            Ok(()) => {
                tracing::info!("removed trusted room device");
                OYNA_OK
            }
            Err(error) => fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not remove room device: {error}"),
            ),
        },
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not revoke device: {error}"),
        ),
    }
}

fn write_utf8_cstr(text: &str, buf: *mut c_char, cap: usize) {
    let max_bytes = cap.saturating_sub(1);
    let mut end = text.len().min(max_bytes);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    // SAFETY: `buf` is non-null with `cap >= 1` writable bytes, so `end + 1 <= cap`.
    unsafe {
        if end > 0 {
            ptr::copy_nonoverlapping(text.as_bytes().as_ptr().cast::<c_char>(), buf, end);
        }
        *buf.add(end) = 0;
    }
}

fn shared_runtime_with_code(
    data_dir: &Path,
    device_name: &str,
) -> Result<Arc<DeviceRuntime>, (i32, String)> {
    {
        let runtimes = runtimes_map();
        if let Some(existing) = runtimes.get(data_dir) {
            set_latest_runtime(existing);
            return Ok(Arc::clone(existing));
        }
    }
    let opened = Arc::new(open_windows_runtime(data_dir, device_name)?);
    let runtime = {
        let mut runtimes = runtimes_map();
        Arc::clone(runtimes.entry(data_dir.to_path_buf()).or_insert(opened))
    };
    set_latest_runtime(&runtime);
    Ok(runtime)
}

#[cfg(windows)]
fn open_windows_runtime(directory: &Path, name: &str) -> Result<DeviceRuntime, (i32, String)> {
    DeviceRuntime::open_windows(directory, name).map_err(|error| {
        (
            OYNA_ERROR_INTERNAL,
            format!("could not open the device identity: {error}"),
        )
    })
}

#[cfg(not(windows))]
fn open_windows_runtime(_directory: &Path, _name: &str) -> Result<DeviceRuntime, (i32, String)> {
    Err((
        crate::OYNA_ERROR_NOT_AVAILABLE,
        "the device identity needs the Windows DPAPI key store; this build is not for Windows"
            .to_owned(),
    ))
}

#[cfg(all(test, windows))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::undocumented_unsafe_blocks
)]
mod tests {
    use std::ffi::{CStr, CString};

    use oyna_core::{DeviceId, DeviceKind, PairedPeer, Platform};

    use super::*;

    #[test]
    fn trusted_devices_enumerate_and_revoke_through_ffi() {
        let dir = tempfile::tempdir().expect("temp dir");
        let dir_cstr = CString::new(dir.path().to_str().unwrap()).unwrap();
        let host_name = CString::new("Desk PC").unwrap();

        let mut identity: *mut OynaIdentity = ptr::null_mut();
        assert_eq!(
            unsafe { oyna_identity_open(dir_cstr.as_ptr(), host_name.as_ptr(), &raw mut identity) },
            OYNA_OK
        );
        assert!(!identity.is_null());

        let room_key = [7u8; oyna_core::PUBLIC_KEY_LEN];
        let peer = PairedPeer {
            public_key: room_key,
            device_id: DeviceId::from_public_key(&room_key),
            name: "Classroom Panel".to_owned(),
            platform: Platform::Android,
        };
        {
            let identity_ref = unsafe { &*identity };
            let mut trust = identity_ref.runtime.trust().lock().unwrap();
            trust
                .add_paired_without_prompt(&peer, Platform::MacOs, DeviceKind::Room, 1_700_000_000)
                .expect("add room device");
        }

        let mut count = 0u32;
        assert_eq!(
            unsafe { oyna_identity_trusted_count(identity.cast::<c_void>(), &raw mut count) },
            OYNA_OK
        );
        assert_eq!(count, 1);

        let mut name_buf = [0 as c_char; 128];
        let mut platform = 0u8;
        let mut control = 1u8;
        let mut key_out = [0u8; oyna_core::PUBLIC_KEY_LEN];
        assert_eq!(
            unsafe {
                oyna_identity_trusted_get(
                    identity.cast::<c_void>(),
                    0,
                    name_buf.as_mut_ptr(),
                    name_buf.len(),
                    &raw mut platform,
                    &raw mut control,
                    key_out.as_mut_ptr(),
                )
            },
            OYNA_OK
        );
        let read_name = unsafe { CStr::from_ptr(name_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(read_name, "Classroom Panel");
        assert_eq!(platform, Platform::Android.as_u8());
        assert_eq!(control, 0);
        assert_eq!(key_out, room_key);

        assert_eq!(
            unsafe { oyna_identity_revoke(identity.cast::<c_void>(), room_key.as_ptr()) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_identity_trusted_count(identity.cast::<c_void>(), &raw mut count) },
            OYNA_OK
        );
        assert_eq!(count, 0);

        unsafe { oyna_identity_free(identity) };
    }
}
