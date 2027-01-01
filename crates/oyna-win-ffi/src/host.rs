//! The Windows host side of the same DLL the viewer uses.
//!
//! The WinUI app is C# and never speaks OYN1 in either direction. This module
//! starts the `oyna-windows-host` engine in-process, keeps its identity and
//! trust store in `%LOCALAPPDATA%\Oyna\device`, and exposes just enough state
//! for the "Share this PC" UI: whether it is running, the port, how many
//! viewers are connected, and how many devices are trusted.
//!
//! Consent and pairing prompts are the engine's native message boxes
//! (`windows-host/src/consent.rs`) unless the shell registers prompt callbacks
//! (`prompts.rs`, ABI 6); the WinUI app does, and shows its own sheets. The
//! shell also opens the two-minute pairing offer and pauses sharing.
//!
//! # Threading
//!
//! `oyna_host_start` returns immediately and the engine runs on its own Rust
//! thread. `oyna_host_stop` signals shutdown and joins that thread, so call it
//! off the UI thread (the WinUI app awaits it in a background task).
//! `oyna_host_status` and `oyna_host_trusted` are cheap and callable from any
//! thread.

use std::ffi::c_char;

use crate::strings::fail_message;
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_OK};

/// The host is not running.
pub const OYNA_HOST_STOPPED: i32 = 0;
/// The host is serving (or about to report its first viewer).
pub const OYNA_HOST_RUNNING: i32 = 1;
/// The host ended with an error; `detail` carries the engine's message.
pub const OYNA_HOST_FAILED: i32 = 2;
/// A stop is in progress.
pub const OYNA_HOST_STOPPING: i32 = 3;

/// What the "Share this PC" action requests.
///
/// Null strings mean "use the default": `%LOCALAPPDATA%\Oyna\device` for the
/// identity and `COMPUTERNAME` for the advertised name.
#[repr(C)]
#[derive(Debug)]
pub struct OynaHostConfig {
    /// Control port; `0` means `oyna_policy::DEFAULT_PORT`.
    pub port: u16,
    /// Frame rate; `0` means 60.
    pub fps: u16,
    /// Bitrate ceiling in kbps; `0` means 50000.
    pub bitrate_kbps: u32,
    /// Every viewer is watch-only.
    pub view_only: u8,
    /// Open the two-minute pairing offer as soon as the host starts.
    pub allow_pairing: u8,
    /// Keeps the struct's pointer fields 8-byte aligned.
    pub reserved: [u8; 2],
    /// Identity and trust directory, UTF-8.
    pub device_dir: *const c_char,
    /// Name other devices see, UTF-8.
    pub instance_name: *const c_char,
    /// Match the viewer's screen: `0` off, `1` match whatever the viewer's
    /// screen turns out to be, `2` never touched so the default applies.
    pub match_screen: u8,
    /// Whether the person has already been told that matching blanks this PC's
    /// screen.
    pub match_confirmed: u8,
    /// Keeps the struct's size a multiple of its alignment.
    pub reserved2: [u8; 2],
}

/// Live host state, filled by `oyna_host_status`.
#[repr(C)]
#[derive(Debug)]
pub struct OynaHostStatus {
    /// One of the `OYNA_HOST_*` constants.
    pub state: i32,
    /// The port the host is configured to serve on.
    pub port: u16,
    /// Whether a new device may pair right now.
    pub pairing_open: u8,
    /// Whether sharing is paused (`oyna_host_set_paused`). ABI 6; was a
    /// reserved zero byte before.
    pub paused: u8,
    /// Viewers connected now.
    pub viewers: u32,
    /// Devices in this PC's trust store.
    pub trusted: u32,
    /// Files a viewer has sent this host since it started.
    pub files_received: u32,
    /// Files the last completed transfer saved. The shell clears this by
    /// calling `oyna_host_ack_files` after it shows the notification.
    pub files_pending: u32,
    /// Viewers connected now that may also control this PC. ABI 6.
    pub controlling: u32,
    /// The controller driver: 0 missing, 1 ready, 2 failed. ABI 10.
    ///
    /// `oyna_host_controller_driver_detail` carries the version when ready and
    /// the reason when failed.
    pub controller_driver: i32,
    /// Pads a viewer attached that this host refused, since it started. ABI 10.
    ///
    /// A non-zero count with `controller_driver == 0` is the case the shell
    /// offers to fix: someone tried to use a controller and nothing injected
    /// it.
    pub pads_refused: u32,
    /// Connected sessions excluding unactivated pre-connects. ABI 27.
    pub activated: u32,
}

/// `match_screen` value for "the person has never touched the setting".
#[cfg(windows)]
pub(crate) const MATCH_SCREEN_DEFAULT: u8 = 2;

/// What the caller asked for about the viewer's screen.
///
/// The mode itself is not here: it comes from the viewer, which is the only side
/// that knows its own screen. A value this build does not recognise is read as
/// the default rather than as off, because a newer shell sending a newer value
/// should not silently disable a feature the person turned on.
#[cfg(windows)]
fn match_screen_request(value: u8) -> oyna_windows_host::host::MatchScreenRequest {
    match value {
        0 => oyna_windows_host::host::MatchScreenRequest::Off,
        _ => oyna_windows_host::host::MatchScreenRequest::Viewer,
    }
}

/// Whether the virtual display driver is installed and reachable.
///
/// `1` when it is, `0` when it is not. The shell uses it to say why "Match the
/// viewer's screen" cannot be used yet, rather than offering a switch that would
/// fail when a viewer connects.
///
/// # Safety
///
/// No arguments, so nothing to promise.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn oyna_virtual_display_available() -> i32 {
    match oyna_windows_host::virtual_display::DriverHandle::open() {
        Ok(_) => 1,
        Err(error) => {
            tracing::debug!(%error, "the virtual display driver is not available");
            0
        }
    }
}

/// Whether the virtual display driver is installed: never, off Windows.
///
/// # Safety
///
/// No arguments, so nothing to promise.
#[cfg(not(windows))]
#[unsafe(no_mangle)]
pub extern "C" fn oyna_virtual_display_available() -> i32 {
    0
}

/// The opaque host handle.
pub struct OynaHost {
    inner: engine::Inner,
}

pub type OynaHostHandle = OynaHost;

impl std::fmt::Debug for OynaHost {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OynaHost")
    }
}

/// Start sharing this PC.
///
/// # Safety
///
/// `config` must be null or point to a readable [`OynaHostConfig`] whose string
/// fields are null or NUL-terminated UTF-8 valid for this call. `out_error`
/// must be null or point to a writable `i32`.
///
/// The returned handle is null on failure; `oyna_last_error_message` says why.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_start(
    config: *const OynaHostConfig,
    out_error: *mut i32,
) -> *mut OynaHost {
    // SAFETY: forwarded from this function's contract.
    match unsafe { engine::start(config, out_error) } {
        Some(host) => Box::into_raw(Box::new(OynaHost { inner: host })),
        None => std::ptr::null_mut(),
    }
}

/// Stop sharing and wait for the engine thread to end.
///
/// # Safety
///
/// `host` must be null or a pointer returned by [`oyna_host_start`] that has
/// not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_stop(host: *mut OynaHost) {
    if host.is_null() {
        return;
    }
    // SAFETY: the caller promises a live handle from `oyna_host_start`.
    unsafe { (*host).inner.stop() };
}

/// Free the handle. Stops the host first, so this is safe to call on a running
/// handle but may block while the engine shuts down.
///
/// # Safety
///
/// `host` must be null or a pointer returned by [`oyna_host_start`] that has
/// not already been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_free(host: *mut OynaHost) {
    if host.is_null() {
        return;
    }
    // SAFETY: the caller gives up ownership of a live handle.
    let boxed = unsafe { Box::from_raw(host) };
    boxed.inner.stop();
}

/// Fill `out_status` with the current state.
///
/// # Safety
///
/// `host` must be null or a live handle; `out_status` must be null or point to
/// a writable [`OynaHostStatus`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_status(
    host: *const OynaHost,
    out_status: *mut OynaHostStatus,
) -> i32 {
    if host.is_null() || out_status.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host and out_status are required",
        );
    }
    // SAFETY: both pointers are checked non-null and the caller promises they
    // are valid for the duration of the call.
    unsafe { (*host).inner.status(&mut *out_status) };
    OYNA_OK
}

/// Let a new device compare codes for the next two minutes.
///
/// # Safety
///
/// `host` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_allow_pairing(host: *const OynaHost) -> i32 {
    if host.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "host is required");
    }
    // SAFETY: the caller promises a live handle.
    unsafe { (*host).inner.allow_pairing() }
}

/// Stop accepting new pairings.
///
/// # Safety
///
/// `host` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_close_pairing(host: *const OynaHost) -> i32 {
    if host.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "host is required");
    }
    // SAFETY: the caller promises a live handle.
    unsafe { (*host).inner.close_pairing() }
}

/// Retrieve the QR matrix from the active scan offer.
///
/// Populates `buffer` with bytes (0 for white, 1 for black) in row-major order,
/// and sets `side` to the matrix width (e.g. 29 or 33).
///
/// # Safety
///
/// `host` must be a live handle; `buffer` must point to writable memory of at
/// least `capacity` bytes; `side` must point to a writable `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_scan_offer_qr(
    host: *mut OynaHostHandle,
    buffer: *mut u8,
    capacity: usize,
    side: *mut u32,
) -> i32 {
    if host.is_null() || buffer.is_null() || side.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, buffer, and side are required",
        );
    }
    // SAFETY: the caller promises a live handle, a writable buffer of `capacity`
    // bytes, and a writable `side` pointer.
    unsafe { (*host).inner.scan_offer_qr(buffer, capacity, side) }
}

/// How many devices this PC trusts.
///
/// # Safety
///
/// `host` must be null or a live handle; `out_count` must be null or point to a
/// writable `u32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_trusted(host: *const OynaHost, out_count: *mut u32) -> i32 {
    if host.is_null() || out_count.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host and out_count are required",
        );
    }
    // SAFETY: both pointers are checked non-null; the handle is live by the
    // caller's contract.
    unsafe { *out_count = u32::try_from((*host).inner.trusted()).unwrap_or(u32::MAX) };
    OYNA_OK
}

/// Pause or resume every session: viewers keep the last picture and hear
/// nothing until resumed. Stopping the host clears the pause.
///
/// # Safety
///
/// `host` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_set_paused(host: *const OynaHost, paused: i32) -> i32 {
    if host.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "host is required");
    }
    // SAFETY: the caller promises a live handle.
    unsafe { (*host).inner.set_paused(paused != 0) }
}

/// Clear the pending file-received count after the shell shows it.
///
/// # Safety
///
/// `host` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_ack_files(host: *const OynaHost) -> i32 {
    if host.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "host is required");
    }
    // SAFETY: the caller promises a live handle.
    unsafe { (*host).inner.ack_files() };
    OYNA_OK
}

/// The name of the viewer on this PC now (the newest when several are), for
/// the sharing banner. Empty when no one is watching. A visitor with no trust
/// record is "Guest"; an address is never shown as a name.
///
/// # Safety
///
/// `host` must be null or a live handle; `buffer` must be null or point to
/// `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_viewer_name(
    host: *const OynaHost,
    buffer: *mut c_char,
    capacity: usize,
) -> i32 {
    if host.is_null() || buffer.is_null() || capacity == 0 {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, buffer and capacity are required",
        );
    }
    // SAFETY: the handle is live by contract.
    let name = unsafe { (*host).inner.viewer_name() };
    // SAFETY: the caller promises `capacity` writable bytes.
    unsafe { write_c_string(&name, buffer, capacity) };
    OYNA_OK
}

/// Whether the trusted device with this 32-byte public key is connected to
/// this PC now (ABI 19), for "Connected now" in the device list. Writes 1 or
/// 0 to `out_connected`. A visitor without a trust record never counts.
///
/// # Safety
///
/// `host` must be null or a live handle; `public_key` must be null or point to
/// 32 readable bytes; `out_connected` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_device_connected(
    host: *const OynaHost,
    public_key: *const u8,
    out_connected: *mut u8,
) -> i32 {
    if host.is_null() || public_key.is_null() || out_connected.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, public_key and out_connected are required",
        );
    }
    let mut key = [0_u8; 32];
    // SAFETY: the caller promises 32 readable bytes.
    key.copy_from_slice(unsafe { std::slice::from_raw_parts(public_key, 32) });
    // SAFETY: the handle is live by contract.
    let connected = unsafe { (*host).inner.device_connected(&key) };
    // SAFETY: the caller promises a writable byte.
    unsafe { *out_connected = u8::from(connected) };
    OYNA_OK
}

/// Empties the list of past sessions in `sessions.json`. Saved devices stay.
///
/// # Safety
///
/// `host` must be null or a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_clear_history(host: *const OynaHost) -> i32 {
    if host.is_null() {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "host is required");
    }
    // SAFETY: the caller promises a live handle.
    unsafe { (*host).inner.clear_history() };
    OYNA_OK
}

/// No transfer from this PC has finished since the last read.
pub const OYNA_SEND_NONE: i32 = 0;
/// The last transfer from this PC reached the device.
pub const OYNA_SEND_DELIVERED: i32 = 1;
/// The last transfer from this PC did not reach the device (refused, stopped
/// or failed); the message says why.
pub const OYNA_SEND_NOT_DELIVERED: i32 = 2;

/// ABI 18: sends files from this PC to the device connected now.
///
/// `paths` holds `count` NUL-terminated UTF-8 paths. On `OYNA_OK` the device's
/// name goes into `name_buffer` (for "Sending to …") and the transfer runs in
/// the session; `oyna_host_send_result` says how it ended. Returns
/// `OYNA_ERROR_NOT_CONNECTED` when no device is connected and
/// `OYNA_ERROR_NOT_AVAILABLE` when a transfer is already running.
///
/// # Safety
///
/// `host` must be null or a live handle; `paths` must be null or point to
/// `count` pointers, each null or a NUL-terminated string valid for this call;
/// `name_buffer` must be null or point to `name_capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_send_files(
    host: *const OynaHost,
    paths: *const *const c_char,
    count: u32,
    name_buffer: *mut c_char,
    name_capacity: usize,
) -> i32 {
    if host.is_null() || paths.is_null() || count == 0 || count > MAX_SEND_PATHS {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host and one to 256 paths are required",
        );
    }
    let mut owned = Vec::with_capacity(count as usize);
    for index in 0..count as usize {
        // SAFETY: the caller promises `count` readable pointers.
        let path = unsafe { *paths.add(index) };
        if path.is_null() {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "a path is null");
        }
        // SAFETY: the caller promises NUL-terminated strings.
        let Ok(path) = unsafe { std::ffi::CStr::from_ptr(path) }.to_str() else {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "a path is not UTF-8");
        };
        owned.push(std::path::PathBuf::from(path));
    }
    // SAFETY: the caller promises a live handle.
    match unsafe { (*host).inner.send_files(owned) } {
        Ok(name) => {
            if !name_buffer.is_null() && name_capacity > 0 {
                // SAFETY: the caller promises `name_capacity` writable bytes.
                unsafe { write_c_string(&name, name_buffer, name_capacity) };
            }
            OYNA_OK
        }
        Err(code) => code,
    }
}

/// At most this many files go in one transfer from this PC.
const MAX_SEND_PATHS: u32 = 256;

/// ABI 18: how the last transfer from this PC ended, once.
///
/// Writes `OYNA_SEND_NONE` to `out_state` while nothing new has finished;
/// otherwise `OYNA_SEND_DELIVERED` or `OYNA_SEND_NOT_DELIVERED` and one
/// sentence for the banner into `buffer`, and forgets the result.
///
/// # Safety
///
/// `host` must be null or a live handle; `buffer` must be null or point to
/// `capacity` writable bytes; `out_state` must be null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_send_result(
    host: *const OynaHost,
    buffer: *mut c_char,
    capacity: usize,
    out_state: *mut i32,
) -> i32 {
    if host.is_null() || buffer.is_null() || capacity == 0 || out_state.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, buffer, capacity and out_state are required",
        );
    }
    // SAFETY: the caller promises a live handle.
    let result = unsafe { (*host).inner.take_send_result() };
    let (state, message) = match result {
        None => (OYNA_SEND_NONE, String::new()),
        Some((true, message)) => (OYNA_SEND_DELIVERED, message),
        Some((false, message)) => (OYNA_SEND_NOT_DELIVERED, message),
    };
    // SAFETY: the caller promises `capacity` writable bytes and a writable
    // state slot.
    unsafe {
        write_c_string(&message, buffer, capacity);
        *out_state = state;
    }
    OYNA_OK
}

/// Copies `text` as a NUL-terminated string, cut at a character boundary so a
/// long name never ends in half a UTF-8 sequence.
///
/// # Safety
///
/// `buffer` must point to `capacity` writable bytes, `capacity > 0`.
unsafe fn write_c_string(text: &str, buffer: *mut c_char, capacity: usize) {
    let mut length = text.len().min(capacity.saturating_sub(1));
    while length > 0 && !text.is_char_boundary(length) {
        length -= 1;
    }
    // SAFETY: `length + 1 <= capacity`, so the write stays inside the buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(text.as_ptr().cast::<c_char>(), buffer, length);
        *buffer.add(length) = 0;
    }
}

/// The last engine error, for the "Share this PC" status line.
///
/// # Safety
///
/// `host` must be null or a live handle; `buffer` must null or point to
/// `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_error(
    host: *const OynaHost,
    buffer: *mut c_char,
    capacity: usize,
) -> i32 {
    if host.is_null() || buffer.is_null() || capacity == 0 {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, buffer and capacity are required",
        );
    }
    // SAFETY: the caller promises a writable buffer of `capacity` bytes; the
    // handle is live by contract.
    let message = unsafe { (*host).inner.error_detail() };
    let bytes = message.as_bytes();
    let length = bytes.len().min(capacity.saturating_sub(1));
    // SAFETY: `length + 1 <= capacity`, so the write stays inside the buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), buffer, length);
        *buffer.add(length) = 0;
    }
    OYNA_OK
}

/// The controller driver's version when it is ready, or the reason it failed.
///
/// Empty when the driver is missing, which is the case the shell answers with
/// an install offer rather than a message.
///
/// # Safety
///
/// `host` must be null or a live handle; `buffer` must be null or point to a
/// writable region of `capacity` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_controller_driver_detail(
    host: *const OynaHost,
    buffer: *mut c_char,
    capacity: usize,
) -> i32 {
    if host.is_null() || buffer.is_null() || capacity == 0 {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host, buffer and capacity are required",
        );
    }
    // SAFETY: the handle is live by contract; the probe is read-only.
    let detail = unsafe { (*host).inner.controller_driver_detail() };
    let bytes = detail.as_bytes();
    let length = bytes.len().min(capacity.saturating_sub(1));
    // SAFETY: `length + 1 <= capacity`, so the write stays inside the buffer.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), buffer, length);
        *buffer.add(length) = 0;
    }
    OYNA_OK
}

/// Check whether this host is currently paused.
///
/// # Safety
///
/// `host` must be null or a live handle; `out_paused` must point to a writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_is_paused(host: *const OynaHost, out_paused: *mut i32) -> i32 {
    if host.is_null() || out_paused.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "host and out_paused are required",
        );
    }
    // SAFETY: caller promises valid pointers.
    let is_paused = unsafe { (*host).inner.is_paused() };
    // SAFETY: caller promises a writable i32 pointer.
    unsafe {
        *out_paused = i32::from(is_paused);
    }
    OYNA_OK
}

#[cfg(windows)]
mod engine {
    use std::ffi::CStr;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    use oyna_device::HostAcceptor;
    use oyna_host_engine::{GamepadSource, HostObserver};
    use oyna_windows_host::device::prepare_with_runtime;
    use oyna_windows_host::{HostArgs, run_with_shutdown_observer_and_coordinator};
    use tokio::sync::watch;

    use super::{
        MATCH_SCREEN_DEFAULT, OYNA_HOST_FAILED, OYNA_HOST_RUNNING, OYNA_HOST_STOPPED,
        OYNA_HOST_STOPPING, OynaHostConfig, OynaHostStatus, match_screen_request,
    };
    use crate::{
        OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE, OYNA_OK,
    };

    fn choose_host_port(requested: u16) -> u16 {
        let preferred = if requested == 0 {
            oyna_policy::DEFAULT_PORT
        } else {
            requested
        };
        if requested != 0 && requested != oyna_policy::DEFAULT_PORT {
            return requested;
        }
        match std::net::TcpListener::bind(("0.0.0.0", preferred)) {
            Ok(listener) => {
                drop(listener);
                preferred
            }
            Err(error) => {
                tracing::warn!(
                    port = preferred,
                    %error,
                    "default host port unavailable; picking an ephemeral port"
                );
                std::net::TcpListener::bind(("0.0.0.0", 0))
                    .and_then(|listener| listener.local_addr())
                    .map_or(preferred, |addr| addr.port())
            }
        }
    }

    fn local_addresses(port: u16) -> Vec<String> {
        let mut addresses: Vec<String> = oyna_bonjour_discovery::get_local_ip_set()
            .into_iter()
            .filter(|ip| ip.is_ipv4() && !ip.is_loopback())
            .map(|ip| format!("{ip}:{port}"))
            .collect();
        addresses.sort();
        if addresses.is_empty() {
            addresses.push(format!("127.0.0.1:{port}"));
        }
        addresses
    }

    /// The engine owns the session; this is the shell-visible projection.
    pub(super) struct Inner {
        shared: Arc<Shared>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    struct Shared {
        state: AtomicI32,
        detail: Mutex<String>,
        viewers: AtomicU32,
        /// Each connected viewer, its control permission and whether it activated.
        sessions: Mutex<Vec<(std::net::SocketAddr, bool, bool)>>,
        /// The public key of each connected viewer that has a trust record,
        /// so the device list can say which of its devices is here now.
        connected_keys: Mutex<Vec<(std::net::SocketAddr, [u8; 32])>>,
        acceptor: Mutex<Option<Arc<HostAcceptor>>>,
        shutdown: Mutex<Option<watch::Sender<bool>>>,
        port: u16,
        files_received: AtomicU32,
        files_pending: AtomicU32,
        /// Pads a viewer attached that this host refused (plan 04 M4).
        pads_refused: AtomicU32,
        /// Who was on this PC, kept in `sessions.json` beside the identity.
        history: Mutex<crate::host_history::HostHistory>,
        /// Hands "Send files…" to the session that is connected now.
        coordinator: Arc<oyna_host_engine::SessionCoordinator>,
        /// The device the last transfer went to, for its result sentence.
        send_target: Mutex<String>,
        /// How the last transfer from this PC ended, until the shell reads it.
        send_result: Mutex<Option<(bool, String)>>,
    }

    impl Shared {
        fn set_state(&self, state: i32, detail: impl Into<String>) {
            self.state.store(state, Ordering::SeqCst);
            if let Ok(mut current) = self.detail.lock() {
                *current = detail.into();
            }
        }

        fn detail(&self) -> String {
            self.detail
                .lock()
                .map_or_else(|_| String::new(), |detail| detail.clone())
        }
    }

    /// Turns engine session events into the numbers the UI shows.
    struct Observer(Arc<Shared>);

    impl HostObserver for Observer {
        fn pad_refused(&self, peer: std::net::SocketAddr, reason: oyna_protocol::PadAssignReason) {
            let refused = self.0.pads_refused.fetch_add(1, Ordering::SeqCst) + 1;
            tracing::info!(%peer, ?reason, refused, "winui host: pad refused");
        }

        fn session_started(&self, peer: std::net::SocketAddr, can_control: bool) {
            let viewers = self.0.viewers.fetch_add(1, Ordering::SeqCst) + 1;
            if let Ok(mut sessions) = self.0.sessions.lock() {
                sessions.push((peer, can_control, false));
            }
            tracing::info!(%peer, can_control, viewers, "winui host: viewer connected");
        }

        fn session_activated(&self, peer: std::net::SocketAddr) {
            if let Ok(mut sessions) = self.0.sessions.lock()
                && let Some((_, _, active)) = sessions.iter_mut().find(|(addr, ..)| *addr == peer)
            {
                *active = true;
            }
        }

        fn session_identified(
            &self,
            peer: std::net::SocketAddr,
            viewer: &oyna_host_engine::ViewerLabel,
        ) {
            let control = self
                .0
                .sessions
                .lock()
                .ok()
                .and_then(|sessions| {
                    sessions
                        .iter()
                        .find(|(address, ..)| *address == peer)
                        .map(|(_, control, _)| *control)
                })
                .unwrap_or(false);
            if let Some(key) = viewer.public_key
                && let Ok(mut keys) = self.0.connected_keys.lock()
            {
                keys.push((peer, key));
            }
            if let Ok(mut history) = self.0.history.lock() {
                history.started(peer, viewer.name.as_deref(), viewer.kind, control);
            }
        }

        fn files_received(&self, peer: std::net::SocketAddr, saved: u16, names: &[String]) {
            if let Ok(mut history) = self.0.history.lock() {
                history.files(peer, saved);
            }
            let total = self
                .0
                .files_received
                .fetch_add(u32::from(saved), Ordering::SeqCst)
                + u32::from(saved);
            self.0
                .files_pending
                .fetch_add(u32::from(saved), Ordering::SeqCst);
            tracing::info!(%peer, saved, total, ?names, "winui host: files received");
        }

        fn session_ended(&self, peer: std::net::SocketAddr) {
            // Two ends cannot race past zero: each start increments before its
            // matching end, and the count is display-only.
            let mut current = self.0.viewers.load(Ordering::SeqCst);
            while current > 0 {
                match self.0.viewers.compare_exchange_weak(
                    current,
                    current - 1,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => break,
                    Err(observed) => current = observed,
                }
            }
            if let Ok(mut sessions) = self.0.sessions.lock()
                && let Some(index) = sessions.iter().position(|(address, ..)| *address == peer)
            {
                sessions.swap_remove(index);
            }
            if let Ok(mut keys) = self.0.connected_keys.lock() {
                keys.retain(|(address, _)| *address != peer);
            }
            if let Ok(mut history) = self.0.history.lock() {
                history.ended(peer);
            }
            tracing::info!(%peer, "winui host: viewer left");
        }

        fn files_sent(
            &self,
            peer: std::net::SocketAddr,
            outcome: &oyna_host_engine::SendFilesOutcome,
        ) {
            let device = match self.0.send_target.lock() {
                Ok(name) if !name.is_empty() => name.clone(),
                _ => "The device".to_owned(),
            };
            tracing::info!(%peer, delivered = outcome.delivered(), "winui host: files sent");
            if let Ok(mut slot) = self.0.send_result.lock() {
                *slot = Some((outcome.delivered(), outcome.sentence(&device)));
            }
        }

        fn permission_problem(&self, message: &str) {
            tracing::warn!(%message, "winui host: permission problem");
        }
    }

    /// SAFETY: the caller's contract of `oyna_host_start` applies.
    pub(super) unsafe fn start(
        config: *const OynaHostConfig,
        out_error: *mut i32,
    ) -> Option<Inner> {
        let defaults = OynaHostConfig {
            port: 0,
            fps: 0,
            bitrate_kbps: 0,
            view_only: 0,
            allow_pairing: 0,
            reserved: [0; 2],
            device_dir: std::ptr::null(),
            instance_name: std::ptr::null(),
            match_screen: MATCH_SCREEN_DEFAULT,
            match_confirmed: 0,
            reserved2: [0; 2],
        };
        let config = if config.is_null() {
            &defaults
        } else {
            // SAFETY: the caller promises a readable config for this call.
            unsafe { &*config }
        };

        let device_dir = match read_optional(config.device_dir, 4096, "device_dir") {
            Ok(Some(path)) => PathBuf::from(path),
            Ok(None) => default_device_dir(),
            Err(message) => return fail(OYNA_ERROR_INVALID_ARGUMENT, &message, out_error),
        };
        let instance_name = match read_optional(config.instance_name, 256, "instance_name") {
            Ok(Some(name)) => name,
            Ok(None) => std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string()),
            Err(message) => return fail(OYNA_ERROR_INVALID_ARGUMENT, &message, out_error),
        };

        let runtime = match crate::identity::shared_runtime(&device_dir, &instance_name) {
            Ok(runtime) => runtime,
            Err(message) => return fail(OYNA_ERROR_INTERNAL, &message, out_error),
        };
        let advertised_name = instance_name;
        let acceptor = prepare_with_runtime(runtime);

        let port = choose_host_port(config.port);
        let shared = Arc::new(Shared {
            state: AtomicI32::new(OYNA_HOST_STOPPED),
            detail: Mutex::new(String::new()),
            viewers: AtomicU32::new(0),
            sessions: Mutex::new(Vec::new()),
            connected_keys: Mutex::new(Vec::new()),
            acceptor: Mutex::new(Some(acceptor.clone())),
            shutdown: Mutex::new(None),
            port,
            files_received: AtomicU32::new(0),
            files_pending: AtomicU32::new(0),
            pads_refused: AtomicU32::new(0),
            history: Mutex::new(crate::host_history::HostHistory::load(Some(
                device_dir.clone(),
            ))),
            coordinator: Arc::new(oyna_host_engine::SessionCoordinator::new()),
            send_target: Mutex::new(String::new()),
            send_result: Mutex::new(None),
        });

        if config.allow_pairing != 0 {
            acceptor.open_pairing_offer();
            if let Err(error) = acceptor.open_scan_offer(local_addresses(port), None) {
                tracing::warn!(?error, "could not open scan pairing offer at start");
            }
        }
        // A new share never starts paused.
        oyna_windows_host::pause::set_paused(false);

        let args = HostArgs {
            bind: "0.0.0.0".to_string(),
            port,
            fps: if config.fps == 0 {
                60
            } else {
                u32::from(config.fps)
            },
            bitrate_kbps: if config.bitrate_kbps == 0 {
                50_000
            } else {
                config.bitrate_kbps
            },
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            device: Some(acceptor),
            opus: true,
            audio_bitrate_kbps: oyna_host_engine::opus::DEFAULT_BITRATE_KBPS,
            audio_redundancy: 0,
            encode_quality: true,
            max_viewers: 4,
            require_consent: false,
            view_only: config.view_only != 0,
            headless: false,
            approvals: None,
            match_screen: match_screen_request(config.match_screen),
            match_confirmed: config.match_confirmed != 0,
            instance_name: (!advertised_name.trim().is_empty()).then_some(advertised_name),
        };

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        if let Ok(mut slot) = shared.shutdown.lock() {
            *slot = Some(shutdown_tx);
        }
        shared.set_state(OYNA_HOST_RUNNING, "");

        let thread_shared = Arc::clone(&shared);
        let observer = Arc::new(Observer(Arc::clone(&shared)));
        let thread = std::thread::Builder::new()
            .name("oyna-winui-host".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        thread_shared.set_state(OYNA_HOST_FAILED, format!("runtime: {error}"));
                        return;
                    }
                };
                let coordinator = Some(Arc::clone(&thread_shared.coordinator));
                match runtime.block_on(run_with_shutdown_observer_and_coordinator(
                    args,
                    shutdown_rx,
                    observer,
                    coordinator,
                )) {
                    Ok(()) => thread_shared.set_state(OYNA_HOST_STOPPED, ""),
                    Err(error) => {
                        tracing::error!(%error, "winui host: engine stopped with an error");
                        thread_shared.set_state(OYNA_HOST_FAILED, error);
                    }
                }
            });

        let thread = match thread {
            Ok(thread) => thread,
            Err(error) => {
                return fail(
                    OYNA_ERROR_INTERNAL,
                    &format!("cannot start the host thread: {error}"),
                    out_error,
                );
            }
        };

        Some(Inner {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    impl Inner {
        pub(super) fn stop(&self) {
            self.shared
                .state
                .store(OYNA_HOST_STOPPING, Ordering::SeqCst);
            if let Ok(mut slot) = self.shared.shutdown.lock()
                && let Some(sender) = slot.take()
                && sender.send(true).is_err()
            {
                tracing::warn!("winui host: the engine had already stopped");
            }
            if let Ok(mut slot) = self.thread.lock()
                && let Some(thread) = slot.take()
                && thread.join().is_err()
            {
                tracing::warn!("winui host: engine thread panicked");
            }
            if self.shared.state.load(Ordering::SeqCst) != OYNA_HOST_FAILED {
                self.shared.set_state(OYNA_HOST_STOPPED, "");
            }
            oyna_windows_host::pause::set_paused(false);
        }

        #[allow(clippy::unused_self)]
        pub(super) fn set_paused(&self, paused: bool) -> i32 {
            oyna_windows_host::pause::set_paused(paused);
            OYNA_OK
        }

        #[allow(clippy::unused_self)]
        /// The controller driver's version or failure reason, probed fresh.
        pub(super) fn controller_driver_detail(&self) -> String {
            oyna_windows_host::gamepad::WindowsGamepads
                .driver()
                .detail()
                .to_owned()
        }

        pub(super) fn status(&self, out: &mut OynaHostStatus) {
            let state = self.shared.state.load(Ordering::SeqCst);
            out.state = state;
            out.port = self.shared.port;
            out.pairing_open = u8::from(self.pairing_open());
            out.paused = u8::from(oyna_windows_host::pause::is_paused());
            out.viewers = self.shared.viewers.load(Ordering::SeqCst);
            out.trusted = u32::try_from(self.trusted()).unwrap_or(u32::MAX);
            out.files_received = self.shared.files_received.load(Ordering::SeqCst);
            out.files_pending = self.shared.files_pending.load(Ordering::SeqCst);
            (out.controlling, out.activated) =
                self.shared
                    .sessions
                    .lock()
                    .map_or((0, u32::MAX), |sessions| {
                        let controlling =
                            sessions.iter().filter(|(_, control, _)| *control).count();
                        let activated = sessions.iter().filter(|(_, _, active)| *active).count();
                        (
                            u32::try_from(controlling).unwrap_or(u32::MAX),
                            u32::try_from(activated).unwrap_or(u32::MAX),
                        )
                    });
            // Probed fresh rather than cached: the driver can be installed
            // mid-session, and the next status must see it without an app
            // restart (plan 04 M4).
            out.controller_driver = oyna_windows_host::gamepad::WindowsGamepads
                .driver()
                .wire_id();
            out.pads_refused = self.shared.pads_refused.load(Ordering::SeqCst);
        }

        #[allow(clippy::unused_self)]
        pub(super) fn viewer_name(&self) -> String {
            self.shared
                .history
                .lock()
                .ok()
                .and_then(|history| history.current_name().map(str::to_owned))
                .unwrap_or_default()
        }

        /// Whether a viewer with this public key is connected now.
        pub(super) fn device_connected(&self, key: &[u8; 32]) -> bool {
            self.shared
                .connected_keys
                .lock()
                .is_ok_and(|keys| keys.iter().any(|(_, connected)| connected == key))
        }

        pub(super) fn clear_history(&self) {
            if let Ok(mut history) = self.shared.history.lock() {
                history.clear();
            }
        }

        pub(super) fn ack_files(&self) {
            self.shared.files_pending.store(0, Ordering::SeqCst);
        }

        /// Hands the files to the connected session; the device's name back.
        pub(super) fn send_files(&self, paths: Vec<PathBuf>) -> Result<String, i32> {
            if !self.is_running() {
                crate::strings::set_last_error("the host is not running");
                return Err(OYNA_ERROR_NOT_AVAILABLE);
            }
            match self.shared.coordinator.send_files(paths) {
                Ok(name) => {
                    if let Ok(mut target) = self.shared.send_target.lock() {
                        target.clone_from(&name);
                    }
                    Ok(name)
                }
                Err(oyna_host_engine::SendFilesError::NoSession) => {
                    crate::strings::set_last_error("no device is connected");
                    Err(crate::OYNA_ERROR_NOT_CONNECTED)
                }
                Err(oyna_host_engine::SendFilesError::Busy) => {
                    crate::strings::set_last_error("files are already being sent");
                    Err(OYNA_ERROR_NOT_AVAILABLE)
                }
            }
        }

        pub(super) fn take_send_result(&self) -> Option<(bool, String)> {
            self.shared
                .send_result
                .lock()
                .ok()
                .and_then(|mut slot| slot.take())
        }

        #[allow(clippy::unused_self)]
        pub(super) fn allow_pairing(&self) -> i32 {
            let acceptor = self
                .shared
                .acceptor
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            match acceptor {
                Some(acceptor) if self.is_running() => {
                    acceptor.open_pairing_offer();
                    if let Err(error) =
                        acceptor.open_scan_offer(local_addresses(self.shared.port), None)
                    {
                        tracing::warn!(?error, "could not open scan pairing offer");
                    }
                    OYNA_OK
                }
                Some(_) => {
                    crate::strings::set_last_error("the host is not running");
                    OYNA_ERROR_NOT_AVAILABLE
                }
                None => {
                    crate::strings::set_last_error("device pairing is not available");
                    OYNA_ERROR_NOT_AVAILABLE
                }
            }
        }

        #[allow(clippy::unused_self)]
        pub(super) fn close_pairing(&self) -> i32 {
            let acceptor = self
                .shared
                .acceptor
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            if let Some(acceptor) = acceptor {
                acceptor.close_pairing_offer();
                acceptor.close_scan_offer();
                OYNA_OK
            } else {
                crate::strings::set_last_error("device pairing is not available");
                OYNA_ERROR_NOT_AVAILABLE
            }
        }

        #[allow(clippy::unused_self)]
        pub(super) unsafe fn scan_offer_qr(
            &self,
            buffer: *mut u8,
            capacity: usize,
            side: *mut u32,
        ) -> i32 {
            if !self.is_running() {
                crate::strings::set_last_error("the host is not running");
                return OYNA_ERROR_NOT_AVAILABLE;
            }
            let acceptor = self
                .shared
                .acceptor
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            let Some(acceptor) = acceptor else {
                crate::strings::set_last_error("device pairing is not available");
                return OYNA_ERROR_NOT_AVAILABLE;
            };

            let payload = match acceptor.current_scan_payload() {
                Some(payload) => payload,
                None => {
                    if acceptor.pairing_offer_open() {
                        match acceptor.open_scan_offer(local_addresses(self.shared.port), None) {
                            Ok(payload) => payload,
                            Err(error) => {
                                crate::strings::set_last_error(&format!(
                                    "cannot open scan offer: {error}"
                                ));
                                return OYNA_ERROR_NOT_AVAILABLE;
                            }
                        }
                    } else {
                        crate::strings::set_last_error("no scan offer is open");
                        return OYNA_ERROR_NOT_AVAILABLE;
                    }
                }
            };

            let matrix = match payload.qr(None) {
                Ok(matrix) => matrix,
                Err(error) => {
                    crate::strings::set_last_error(&format!("cannot generate QR matrix: {error}"));
                    return OYNA_ERROR_INTERNAL;
                }
            };

            // SAFETY: the caller promises side is a valid, writable pointer.
            unsafe {
                *side = matrix.width;
            }

            let needed = (matrix.width as usize) * (matrix.width as usize);
            if capacity < needed {
                crate::strings::set_last_error("buffer too small for QR matrix");
                return OYNA_ERROR_INVALID_ARGUMENT;
            }

            // SAFETY: the caller promises buffer has at least `capacity` bytes writable.
            unsafe {
                for (i, &dark) in matrix.modules.iter().enumerate() {
                    *buffer.add(i) = u8::from(dark);
                }
            }
            OYNA_OK
        }

        #[allow(clippy::unused_self)]
        pub(super) fn trusted(&self) -> usize {
            self.shared
                .acceptor
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .map_or(0, |acceptor| acceptor.trusted_device_count())
        }

        #[allow(clippy::unused_self)]
        pub(super) fn error_detail(&self) -> String {
            self.shared.detail()
        }

        #[allow(clippy::unused_self)]
        pub(super) fn is_paused(&self) -> bool {
            oyna_windows_host::pause::is_paused()
        }

        fn pairing_open(&self) -> bool {
            self.shared
                .acceptor
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
                .is_some_and(|acceptor| acceptor.pairing_offer_open())
        }

        fn is_running(&self) -> bool {
            matches!(
                self.shared.state.load(Ordering::SeqCst),
                OYNA_HOST_RUNNING | OYNA_HOST_STOPPING
            )
        }
    }

    fn default_device_dir() -> PathBuf {
        // The viewer's identity lives here too (App.xaml.cs), and the path is
        // outside the Velopack install root: an update must not wipe trust.
        std::env::var_os("LOCALAPPDATA").map_or_else(
            || Path::new(".").join("OynaData").join("device"),
            |base| PathBuf::from(base).join("OynaData").join("device"),
        )
    }

    fn read_optional(
        pointer: *const std::ffi::c_char,
        limit: usize,
        field: &str,
    ) -> Result<Option<String>, String> {
        if pointer.is_null() {
            return Ok(None);
        }
        // SAFETY: the caller promises a NUL-terminated string for this call.
        let value = unsafe { CStr::from_ptr(pointer) };
        let text = value
            .to_str()
            .map_err(|_| format!("{field} is not UTF-8"))?;
        if text.len() > limit {
            return Err(format!("{field} is longer than {limit} bytes"));
        }
        Ok(Some(text.to_string()))
    }

    fn fail(code: i32, message: &str, out_error: *mut i32) -> Option<Inner> {
        // SAFETY: the caller promises a writable error slot or null.
        unsafe {
            crate::strings::fail(code, message, out_error);
        }
        None
    }
}

#[cfg(not(windows))]
mod engine {
    use super::{OynaHostConfig, OynaHostStatus};
    use crate::{OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};

    pub(super) struct Inner;

    /// SAFETY: mirrors the Windows signature; nothing is dereferenced.
    pub(super) unsafe fn start(
        _config: *const OynaHostConfig,
        out_error: *mut i32,
    ) -> Option<Inner> {
        // SAFETY: the caller promises a writable error slot or null.
        unsafe {
            crate::strings::fail(
                OYNA_ERROR_NOT_AVAILABLE,
                "sharing this PC is Windows-only",
                out_error,
            );
        }
        None
    }

    impl Inner {
        #[allow(clippy::unused_self)]
        pub(super) fn stop(&self) {}

        #[allow(clippy::unused_self)]
        pub(super) fn controller_driver_detail(&self) -> String {
            String::new()
        }

        #[allow(clippy::unused_self)]
        pub(super) fn status(&self, out: &mut OynaHostStatus) {
            out.state = super::OYNA_HOST_STOPPED;
            out.port = 0;
            out.pairing_open = 0;
            out.paused = 0;
            out.viewers = 0;
            out.activated = 0;
            out.trusted = 0;
            out.files_received = 0;
            out.files_pending = 0;
            out.controlling = 0;
            out.controller_driver = 0;
            out.pads_refused = 0;
        }

        #[allow(clippy::unused_self)]
        pub(super) fn set_paused(&self, _paused: bool) -> i32 {
            OYNA_ERROR_NOT_AVAILABLE
        }

        #[allow(clippy::unused_self)]
        pub(super) fn ack_files(&self) {}

        #[allow(clippy::unused_self, clippy::needless_pass_by_value)]
        pub(super) fn send_files(&self, _paths: Vec<std::path::PathBuf>) -> Result<String, i32> {
            crate::strings::set_last_error("sharing this PC is Windows-only");
            Err(OYNA_ERROR_NOT_AVAILABLE)
        }

        #[allow(clippy::unused_self)]
        pub(super) fn take_send_result(&self) -> Option<(bool, String)> {
            None
        }

        #[allow(clippy::unused_self)]
        pub(super) fn viewer_name(&self) -> String {
            String::new()
        }

        #[allow(clippy::unused_self)]
        pub(super) fn device_connected(&self, _key: &[u8; 32]) -> bool {
            false
        }

        #[allow(clippy::unused_self)]
        pub(super) fn clear_history(&self) {}

        #[allow(clippy::unused_self)]
        pub(super) fn allow_pairing(&self) -> i32 {
            OYNA_ERROR_NOT_AVAILABLE
        }

        #[allow(clippy::unused_self)]
        pub(super) fn close_pairing(&self) -> i32 {
            OYNA_OK
        }

        #[allow(clippy::unused_self)]
        pub(super) unsafe fn scan_offer_qr(
            &self,
            _buffer: *mut u8,
            _capacity: usize,
            _side: *mut u32,
        ) -> i32 {
            crate::strings::set_last_error("sharing this PC is Windows-only");
            OYNA_ERROR_NOT_AVAILABLE
        }

        #[allow(clippy::unused_self)]
        pub(super) fn trusted(&self) -> usize {
            0
        }

        #[allow(clippy::unused_self)]
        pub(super) fn error_detail(&self) -> String {
            "sharing this PC is Windows-only".to_string()
        }

        #[allow(clippy::unused_self)]
        pub(super) fn is_paused(&self) -> bool {
            false
        }
    }
}
