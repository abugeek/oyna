//! Host discovery over the same mDNS browse the Tauri app uses.
//!
//! `oyna_discovery_start` runs one `scan_oyna_hosts` round on its own thread
//! and calls the callback once per host, then the thread ends. One round per
//! start keeps the network use bounded: each round also sweeps `/24` on port
//! 5901 for hosts whose multicast is blocked, which is not something to repeat
//! on a timer. `oyna_discovery_stop` cancels between hosts and joins.

use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use oyna_bonjour_discovery::OynaHost;

use crate::strings::{c_string, fail};
use crate::{OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT};

/// How long mDNS listens before the scan gives up, matching the Tauri client's
/// discovery budget.
const SCAN_WINDOW_MS: u64 = 1_400;

/// One discovered host, borrowed for the duration of the callback.
///
/// Every string is NUL-terminated UTF-8 owned by the DLL and valid only until
/// the callback returns. Copy what must outlive it.
#[repr(C)]
pub struct OynaHostRecord {
    /// Advertised name, or the service instance name when TXT has none.
    pub name: *const std::ffi::c_char,
    /// IPv4 or IPv6 address, as text.
    pub host: *const std::ffi::c_char,
    /// TXT `role`: `host`, `loginwindow`, or `unknown` from the TCP fallback.
    pub role: *const std::ffi::c_char,
    /// TXT `security`: `pinned-tls13`, `legacy`, or `unknown`.
    pub security: *const std::ffi::c_char,
    /// Control port (5901 on both hosts).
    pub port: u16,
    /// `reserved[0]` is `1` when this host resolved as a trusted/paired device
    /// (ABI 13); remaining bytes are zero and keep the C struct 8-byte aligned.
    pub reserved: [u8; 6],
}

impl std::fmt::Debug for OynaHostRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaHostRecord")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

/// Called once per discovered host, on the discovery thread.
pub type OynaHostCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, host: *const OynaHostRecord)>;

struct DiscoveryShared {
    stop: AtomicBool,
    callback: OynaHostCallback,
    /// The C# `user_data` pointer as an integer so the shared state is `Send`.
    user_data: usize,
}

/// Handle for one discovery round. Opaque to C#.
pub struct OynaDiscovery {
    shared: Arc<DiscoveryShared>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for OynaDiscovery {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaDiscovery")
            .finish_non_exhaustive()
    }
}

/// Start one discovery round.
///
/// Returns a handle immediately; the callback fires from a background thread.
/// Stop the round with [`oyna_discovery_stop`], which also frees the handle.
/// Start again for a refresh.
///
/// # Safety
///
/// `callback` must be a valid function pointer that stays callable until
/// `oyna_discovery_stop` returns. `user_data` is passed through untouched and
/// must stay valid for the same window. `out_error` must be null or point to a
/// writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_discovery_start(
    callback: OynaHostCallback,
    user_data: *mut c_void,
    out_error: *mut i32,
) -> *mut OynaDiscovery {
    if callback.is_none() {
        // SAFETY: `out_error` is null or writable, per this function's contract.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_discovery_start: callback is required",
                out_error,
            );
        }
        return ptr::null_mut();
    }
    let shared = Arc::new(DiscoveryShared {
        stop: AtomicBool::new(false),
        callback,
        user_data: user_data.addr(),
    });
    let worker = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("oyna-discovery".to_owned())
        .spawn(move || scan_once(&worker));
    match spawned {
        Ok(thread) => Box::into_raw(Box::new(OynaDiscovery {
            shared,
            thread: Some(thread),
        })),
        Err(error) => {
            // SAFETY: `out_error` is null or writable, per this function's contract.
            unsafe {
                fail(
                    OYNA_ERROR_INTERNAL,
                    &format!("could not start the discovery thread: {error}"),
                    out_error,
                );
            }
            ptr::null_mut()
        }
    }
}

/// Stop the round and free the handle. Safe to call with null.
///
/// Blocks until the scanning thread exits: up to the mDNS window plus the
/// `/24` probe, about three seconds. Do not call it from the discovery
/// callback itself, and do not call it on a UI thread.
///
/// # Safety
///
/// `discovery` must be null or a pointer returned by
/// [`oyna_discovery_start`] that has not been stopped yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_discovery_stop(discovery: *mut OynaDiscovery) {
    if discovery.is_null() {
        return;
    }
    // SAFETY: non-null and produced by `Box::into_raw` in start, not yet freed.
    let OynaDiscovery { shared, thread } = *unsafe { Box::from_raw(discovery) };
    shared.stop.store(true, Ordering::Release);
    if let Some(thread) = thread
        && thread.join().is_err()
    {
        tracing::warn!("the discovery thread panicked");
    }
}

fn scan_once(shared: &DiscoveryShared) {
    let mut seen: HashSet<(String, u16)> = HashSet::new();
    let mut hosts = oyna_bonjour_discovery::scan_oyna_hosts(SCAN_WINDOW_MS);
    if let Some(runtime) = crate::identity::latest_runtime() {
        let now = std::time::SystemTime::now();
        oyna_bonjour_discovery::remove_own_hosts(&mut hosts, runtime.advertising_key(), now);
        if let Ok(trust) = runtime.trust().lock() {
            let trusted = trust.devices();
            drop(trust);
            oyna_bonjour_discovery::resolve_trusted_hosts(&mut hosts, &trusted, now);
        }
    }
    for host in hosts {
        if shared.stop.load(Ordering::Acquire) {
            return;
        }
        if !seen.insert((host.ip.clone(), host.port)) {
            continue;
        }
        report(shared, &host);
    }
}

fn report(shared: &DiscoveryShared, host: &OynaHost) {
    let Some(callback) = shared.callback else {
        return;
    };
    let name = c_string(&host.name);
    let address = c_string(&host.ip);
    let role = c_string(&host.role);
    let security = c_string(&host.security);
    let mut reserved = [0u8; 6];
    reserved[0] = u8::from(host.paired);
    let record = OynaHostRecord {
        name: name.as_ptr(),
        host: address.as_ptr(),
        role: role.as_ptr(),
        security: security.as_ptr(),
        port: host.port,
        reserved,
    };
    // SAFETY: the callback was validated non-null in start, the caller keeps it
    // callable until stop returns, and every pointer in `record` outlives the
    // call because the `CString`s are alive in this scope.
    unsafe {
        callback(
            std::ptr::with_exposed_provenance_mut(shared.user_data),
            &raw const record,
        );
    }
}
