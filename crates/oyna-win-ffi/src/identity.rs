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

use oyna_core::{DeviceKind, Permissions};
use oyna_device::DeviceRuntime;

use crate::strings::{fail_message, read_string};
use crate::{OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};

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
    let is_saved = trust
        .device(&key)
        .is_some_and(oyna_core::TrustedDevice::is_saved);
    if is_saved {
        match trust.remove_saved_device(&key) {
            Ok(()) => {
                tracing::info!("removed saved device");
                OYNA_OK
            }
            Err(error) => fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not remove saved device: {error}"),
            ),
        }
    } else {
        match trust.revoke(&key, identity.runtime.identity(), now) {
            Ok(_) => {
                tracing::info!("revoked trusted device");
                OYNA_OK
            }
            Err(error) => fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not revoke device: {error}"),
            ),
        }
    }
}

/// Reads the current device name into `name_buf` (up to `name_cap` bytes, NUL-terminated).
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `name_buf` must point to `name_cap` writable bytes (`name_cap >= 1`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_device_name(
    identity: *const c_void,
    name_buf: *mut c_char,
    name_cap: usize,
) -> i32 {
    if identity.is_null() || name_buf.is_null() || name_cap == 0 {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity, name_buf, and non-zero name_cap are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let name = identity.runtime.device_name();
    write_utf8_cstr(&name, name_buf, name_cap);
    OYNA_OK
}

/// Validates and persists a new chosen device name.
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `name` must be a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_set_device_name(
    identity: *const c_void,
    name: *const c_char,
) -> i32 {
    if identity.is_null() || name.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity and name are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    // SAFETY: `name` is non-null NUL-terminated UTF-8 per contract.
    let name = match unsafe { read_string(name, MAX_NAME_BYTES, "name") } {
        Ok(value) => value,
        Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
    };
    match identity.runtime.set_device_name(&name) {
        Ok(()) => OYNA_OK,
        Err(oyna_device::DeviceError::Identity(oyna_core::Error::InvalidDeviceName)) => {
            fail_message(OYNA_ERROR_INVALID_ARGUMENT, "invalid device name")
        }
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not save device name: {error}"),
        ),
    }
}

/// Writes `1` to `out_chosen` if the person has explicitly saved a device name,
/// or `0` if still using the fallback guess.
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// `out_chosen` must point to a writable `u8`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_has_chosen_name(
    identity: *const c_void,
    out_chosen: *mut u8,
) -> i32 {
    if identity.is_null() || out_chosen.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity and out_chosen are required",
        );
    }
    // SAFETY: `identity` was checked non-null and points to a live `OynaIdentity` per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let chosen = u8::from(identity.runtime.has_chosen_name());
    // SAFETY: `out_chosen` was checked non-null and is writable per contract.
    unsafe { *out_chosen = chosen };
    OYNA_OK
}

/// Reads tier and per-device metadata for the trusted device at `index`.
///
/// `out_kind` receives `0` for Personal ("My Devices") or `1` for Saved.
/// `out_ask_each_time` receives `0` or `1`.
/// `out_permissions_bits` receives the 4-bit `Permissions` mask.
/// `out_last_seen` receives Unix seconds (`0` = never).
/// `nickname_buf` receives the NUL-terminated UTF-8 nickname (empty if unset).
///
/// # Safety
///
/// `identity` must be a live handle returned by [`oyna_identity_open`].
/// All non-null output pointers must be writable (`nickname_cap >= 1` when
/// `nickname_buf` is non-null).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_trusted_meta(
    identity: *const c_void,
    index: u32,
    out_kind: *mut u8,
    out_ask_each_time: *mut u8,
    out_permissions_bits: *mut u8,
    out_last_seen: *mut u64,
    nickname_buf: *mut c_char,
    nickname_cap: usize,
) -> i32 {
    if identity.is_null()
        || out_kind.is_null()
        || out_ask_each_time.is_null()
        || out_permissions_bits.is_null()
        || out_last_seen.is_null()
        || nickname_buf.is_null()
        || nickname_cap == 0
    {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "identity, output pointers, and non-zero nickname_cap are required",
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
    let kind_byte = match device.kind {
        DeviceKind::Personal => 0u8,
        DeviceKind::Saved => 1u8,
    };
    write_utf8_cstr(
        device.nickname.as_deref().unwrap_or(""),
        nickname_buf,
        nickname_cap,
    );
    // SAFETY: all output pointers were checked non-null and are writable per contract.
    unsafe {
        *out_kind = kind_byte;
        *out_ask_each_time = u8::from(device.ask_each_time);
        *out_permissions_bits = device.permissions.bits();
        *out_last_seen = device.last_seen;
    }
    OYNA_OK
}

fn read_key32(public_key: *const u8) -> Option<[u8; oyna_core::PUBLIC_KEY_LEN]> {
    if public_key.is_null() {
        return None;
    }
    let mut key = [0u8; oyna_core::PUBLIC_KEY_LEN];
    // SAFETY: caller guarantees `public_key` points to 32 readable bytes when non-null.
    unsafe {
        ptr::copy_nonoverlapping(public_key, key.as_mut_ptr(), oyna_core::PUBLIC_KEY_LEN);
    }
    Some(key)
}

/// Sets whether a Saved device prompts on each connect (`ask != 0`).
///
/// # Safety
///
/// `identity` must be a live handle; `public_key` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_set_ask_each_time(
    identity: *const c_void,
    public_key: *const u8,
    ask: u8,
) -> i32 {
    let Some(key) = read_key32(public_key) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "public_key is required");
    };
    // SAFETY: non-null or null per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let Ok(mut trust) = identity.runtime.trust().lock() else {
        return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
    };
    match trust.set_ask_each_time(&key, ask != 0) {
        Ok(()) => OYNA_OK,
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not update ask_each_time: {error}"),
        ),
    }
}

/// Sends a sleeping trusted device its magic packet (plan 17).
///
/// `out_sent` receives how many datagrams went out. Blocks about 200 ms, so
/// call it off the UI thread, then connect as usual and allow the device up
/// to 30 s to answer. Returns [`OYNA_ERROR_NOT_AVAILABLE`] when the device
/// has not said how to wake it.
///
/// # Safety
///
/// `identity` must be a live handle; `public_key` must point to 32 readable
/// bytes; `out_sent` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_wake(
    identity: *const c_void,
    public_key: *const u8,
    out_sent: *mut u32,
) -> i32 {
    if out_sent.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "out_sent is required");
    }
    let Some(key) = read_key32(public_key) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "public_key is required");
    };
    // SAFETY: non-null or null per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let details = match identity.runtime.trust().lock() {
        Ok(trust) => trust.wake_for(&key).cloned(),
        Err(_) => return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned"),
    };
    let Some(details) = details else {
        return fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "this device has not said how to wake it",
        );
    };
    match oyna_core::wake::send_now(&details) {
        Ok(sent) => {
            // SAFETY: `out_sent` was checked non-null and is writable per contract.
            unsafe { *out_sent = u32::try_from(sent).unwrap_or(u32::MAX) };
            OYNA_OK
        }
        Err(error) => fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            &format!("could not send the wake packet: {error}"),
        ),
    }
}

/// Updates permissions for a stored device from the 4-bit `Permissions` mask.
///
/// # Safety
///
/// `identity` must be a live handle; `public_key` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_set_permissions(
    identity: *const c_void,
    public_key: *const u8,
    permissions_bits: u8,
) -> i32 {
    let Some(key) = read_key32(public_key) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "public_key is required");
    };
    let Some(permissions) = Permissions::from_bits(permissions_bits) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "invalid permissions bits");
    };
    // SAFETY: non-null or null per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let Ok(mut trust) = identity.runtime.trust().lock() else {
        return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
    };
    match trust.set_permissions(&key, permissions) {
        Ok(()) => OYNA_OK,
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not update permissions: {error}"),
        ),
    }
}

/// Sets or clears (`nickname == NULL` or empty) a local-only nickname for a stored device.
///
/// # Safety
///
/// `identity` must be a live handle; `public_key` must point to 32 readable bytes;
/// `nickname` must be null or NUL-terminated UTF-8.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_set_nickname(
    identity: *const c_void,
    public_key: *const u8,
    nickname: *const c_char,
) -> i32 {
    let Some(key) = read_key32(public_key) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "public_key is required");
    };
    // SAFETY: non-null or null per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    let nick = if nickname.is_null() {
        None
    } else {
        // SAFETY: `nickname` is non-null NUL-terminated UTF-8 per contract.
        match unsafe { read_string(nickname, MAX_NAME_BYTES, "nickname") } {
            Ok(value) if value.is_empty() => None,
            Ok(value) => Some(value),
            Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
        }
    };
    let Ok(mut trust) = identity.runtime.trust().lock() else {
        return fail_message(OYNA_ERROR_INTERNAL, "trust store lock poisoned");
    };
    match trust.set_nickname(&key, nick) {
        Ok(()) => OYNA_OK,
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not update nickname: {error}"),
        ),
    }
}

/// Promotes a Saved device to My Devices ("Personal"), prompting for OS unlock first.
///
/// # Safety
///
/// `identity` must be a live handle; `public_key` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_identity_promote_to_mine(
    identity: *const c_void,
    public_key: *const u8,
) -> i32 {
    let Some(key) = read_key32(public_key) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "public_key is required");
    };
    // SAFETY: non-null or null per contract.
    let Some(identity) = (unsafe { identity.cast::<OynaIdentity>().as_ref() }) else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "identity is required");
    };
    match identity.runtime.promote_to_mine(&key) {
        Ok(_) => OYNA_OK,
        Err(error) => fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not promote device: {error}"),
        ),
    }
}

/// Soft cap warning threshold for the number of devices in My Devices.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_identity_my_devices_soft_cap() -> u32 {
    u32::try_from(oyna_core::MY_DEVICES_SOFT_CAP).unwrap_or(8)
}

pub(crate) fn write_utf8_cstr(text: &str, buf: *mut c_char, cap: usize) {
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

        let saved_key = [7u8; oyna_core::PUBLIC_KEY_LEN];
        let peer = PairedPeer {
            public_key: saved_key,
            device_id: DeviceId::from_public_key(&saved_key),
            name: "Friend's Laptop".to_owned(),
            platform: Platform::Android,
        };
        {
            let identity_ref = unsafe { &*identity };
            let mut trust = identity_ref.runtime.trust().lock().unwrap();
            trust
                .add_paired_without_prompt(&peer, Platform::MacOs, DeviceKind::Saved, 1_700_000_000)
                .expect("add saved device");
        }

        let mut count = 0u32;
        assert_eq!(
            unsafe { oyna_identity_trusted_count(identity.cast::<c_void>(), &raw mut count) },
            OYNA_OK
        );
        assert_eq!(count, 1);

        let mut name_buf = [0 as c_char; 128];
        let mut platform = 0u8;
        let mut control = 0u8;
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
        assert_eq!(read_name, "Friend's Laptop");
        assert_eq!(platform, Platform::Android.as_u8());
        assert_eq!(control, 1);
        assert_eq!(key_out, saved_key);

        let mut kind = 255u8;
        let mut ask = 0u8;
        let mut perms = 0u8;
        let mut last_seen = 123u64;
        let mut nick_buf = [0 as c_char; 128];
        assert_eq!(
            unsafe {
                oyna_identity_trusted_meta(
                    identity.cast::<c_void>(),
                    0,
                    &raw mut kind,
                    &raw mut ask,
                    &raw mut perms,
                    &raw mut last_seen,
                    nick_buf.as_mut_ptr(),
                    nick_buf.len(),
                )
            },
            OYNA_OK
        );
        assert_eq!(kind, 1);
        assert_eq!(ask, 1);
        assert_eq!(perms, Permissions::SAVED_DEFAULT.bits());
        assert_eq!(last_seen, 0);

        let nick_c = CString::new("Ali's Work Laptop").unwrap();
        assert_eq!(
            unsafe {
                oyna_identity_set_nickname(
                    identity.cast::<c_void>(),
                    saved_key.as_ptr(),
                    nick_c.as_ptr(),
                )
            },
            OYNA_OK
        );
        assert_eq!(
            unsafe {
                oyna_identity_set_ask_each_time(identity.cast::<c_void>(), saved_key.as_ptr(), 0)
            },
            OYNA_OK
        );
        assert_eq!(
            unsafe {
                oyna_identity_set_permissions(
                    identity.cast::<c_void>(),
                    saved_key.as_ptr(),
                    Permissions::ALL_PERSONAL.bits(),
                )
            },
            OYNA_OK
        );
        assert_eq!(
            unsafe {
                oyna_identity_trusted_meta(
                    identity.cast::<c_void>(),
                    0,
                    &raw mut kind,
                    &raw mut ask,
                    &raw mut perms,
                    &raw mut last_seen,
                    nick_buf.as_mut_ptr(),
                    nick_buf.len(),
                )
            },
            OYNA_OK
        );
        assert_eq!(ask, 0);
        assert_eq!(perms, Permissions::ALL_PERSONAL.bits());
        let read_nick = unsafe { CStr::from_ptr(nick_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(read_nick, "Ali's Work Laptop");

        assert_eq!(
            unsafe { oyna_identity_revoke(identity.cast::<c_void>(), saved_key.as_ptr()) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_identity_trusted_count(identity.cast::<c_void>(), &raw mut count) },
            OYNA_OK
        );
        assert_eq!(count, 0);
        assert_eq!(oyna_identity_my_devices_soft_cap(), 8);

        let mut chosen = 1u8;
        assert_eq!(
            unsafe { oyna_identity_has_chosen_name(identity.cast::<c_void>(), &raw mut chosen) },
            OYNA_OK
        );
        assert_eq!(chosen, 0);

        let new_name = CString::new("Studio Desktop").unwrap();
        assert_eq!(
            unsafe { oyna_identity_set_device_name(identity.cast::<c_void>(), new_name.as_ptr()) },
            OYNA_OK
        );
        assert_eq!(
            unsafe { oyna_identity_has_chosen_name(identity.cast::<c_void>(), &raw mut chosen) },
            OYNA_OK
        );
        assert_eq!(chosen, 1);
        assert_eq!(
            unsafe {
                oyna_identity_device_name(
                    identity.cast::<c_void>(),
                    name_buf.as_mut_ptr(),
                    name_buf.len(),
                )
            },
            OYNA_OK
        );
        let read_dev_name = unsafe { CStr::from_ptr(name_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        assert_eq!(read_dev_name, "Studio Desktop");

        unsafe { oyna_identity_free(identity) };
    }
}
