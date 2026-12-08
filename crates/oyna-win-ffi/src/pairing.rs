//! Device pairing: the comparison flow the Mac host shows as a six-digit code
//! and a four-slot emblem.
//!
//! The C# side gets the code through a callback, draws it beside the emblem,
//! and answers with [`oyna_pairing_answer`]. Rust runs the TLS exchange through
//! [`oyna_device::pair_with`], which adds the host to this device's trust store
//! on success; later sessions then use `OYNA_AUTH_DEVICE`.
//!
//! One pairing at a time per handle. A second request replaces the first, which
//! is rejected, matching the host's own "one prompt at a time" rule.

use std::ffi::{c_char, c_void};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use oyna_core::PairingTier;
use oyna_device::{DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

use crate::identity::OynaIdentity;
use crate::strings::{c_string, fail, fail_message, read_string};
use crate::{
    OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_CONNECTED, OYNA_OK,
    OYNA_PAIR_ACCEPT, OYNA_PAIR_ACCEPT_MINE, OYNA_PAIR_ACCEPT_ONCE, OYNA_PAIR_ENTER_CODE,
    OYNA_PAIR_REJECT, OYNA_PAIRING_DECLINED, OYNA_PAIRING_FAILED, OYNA_PAIRING_PAIRED,
    OYNA_PAIRING_PAIRED_MINE, OYNA_PAIRING_PAIRED_ONCE,
};

/// The longest accepted host name or address, in bytes.
const MAX_HOST_BYTES: usize = 255;
/// The longest accepted typed code, in bytes.
const MAX_CODE_BYTES: usize = 16;
/// How long the TCP connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Called when the comparison is ready.
///
/// `peer_name`, `digits` are NUL-terminated UTF-8 and borrowed for the call.
/// `shapes` and `colors` point to four bytes each: shape and colour indices
/// (`0..8`) for the four emblem slots, in the same order every Oyna surface
/// draws them.
pub type OynaPairingRequestCallback = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        peer_name: *const c_char,
        digits: *const c_char,
        shapes: *const u8,
        colors: *const u8,
    ),
>;

/// Called once when the pairing ends.
///
/// `status` is `OYNA_PAIRING_*`; `detail` is a message for `FAILED`/`DECLINED`
/// and null for `PAIRED`. The pointer is borrowed for the call.
pub type OynaPairingResultCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, status: i32, detail: *const c_char)>;

struct PairingShared {
    cancelled: AtomicBool,
    prompt: Mutex<Option<oneshot::Sender<PairingAnswer>>>,
    local_choice: Mutex<Option<PairingTier>>,
    downgraded: AtomicBool,
    on_request: OynaPairingRequestCallback,
    on_result: OynaPairingResultCallback,
    user_data: usize,
}

impl PairingShared {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn lock_prompt(&self) -> MutexGuard<'_, Option<oneshot::Sender<PairingAnswer>>> {
        self.prompt.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit_request(&self, request: &PairingRequest) {
        if self.is_cancelled() {
            return;
        }
        let Some(callback) = self.on_request else {
            return;
        };
        let peer = c_string(&request.peer_name);
        let digits = c_string(&request.digits);
        let mut shapes = [0u8; 4];
        let mut colors = [0u8; 4];
        // Same derivation as `oyna_core::Emblem::from_seed` (kept local so the
        // C ABI does not depend on the pairing implementation).
        for (index, byte) in request.emblem_seed.iter().take(4).enumerate() {
            shapes[index] = byte & 7;
            colors[index] = (byte >> 3) & 7;
        }
        // SAFETY: the callback is validated non-null in start and stays
        // callable until the pairing is freed; every argument outlives the call.
        unsafe {
            callback(
                crate::strings::user_data(self.user_data),
                peer.as_ptr(),
                digits.as_ptr(),
                shapes.as_ptr(),
                colors.as_ptr(),
            );
        }
    }

    fn emit_result(&self, status: i32, detail: Option<&str>) {
        if self.is_cancelled() {
            tracing::info!(status, "pairing result suppressed: handle cancelled");
            return;
        }
        let Some(callback) = self.on_result else {
            tracing::warn!(status, "pairing result has no callback");
            return;
        };
        tracing::info!(status, "emitting the pairing result");
        let detail = detail.map(c_string);
        let pointer = detail
            .as_ref()
            .map_or(std::ptr::null(), |value| value.as_ptr());
        // SAFETY: as in `emit_request`.
        unsafe {
            callback(crate::strings::user_data(self.user_data), status, pointer);
        }
    }
}

struct FfiPrompt {
    shared: Arc<PairingShared>,
}

impl PairingPrompt for FfiPrompt {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            if self.shared.is_cancelled() {
                return PairingAnswer::Reject;
            }
            let (sender, receiver) = oneshot::channel();
            *self.shared.lock_prompt() = Some(sender);
            self.shared.emit_request(&request);
            receiver.await.unwrap_or(PairingAnswer::Reject)
        })
    }
}

/// One pairing attempt. Opaque to C#.
pub struct OynaPairing {
    shared: Arc<PairingShared>,
}

impl std::fmt::Debug for OynaPairing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("OynaPairing")
    }
}

/// Start pairing with `host:port`.
///
/// Returns a handle immediately; `on_request` fires when the comparison is
/// ready and `on_result` exactly once when it ends. Answer with
/// [`oyna_pairing_answer`]. Free the handle after `on_result`.
///
/// # Safety
///
/// `identity` must be a live handle from [`crate::oyna_identity_open`];
/// `host` must be NUL-terminated UTF-8; the two callbacks and `user_data` must
/// stay callable until the result callback returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_pairing_start(
    identity: *const OynaIdentity,
    host: *const c_char,
    port: u16,
    on_request: OynaPairingRequestCallback,
    on_result: OynaPairingResultCallback,
    user_data: *mut c_void,
    out_error: *mut i32,
) -> *mut OynaPairing {
    if on_request.is_none() || on_result.is_none() {
        // SAFETY: `out_error` is null or writable, per this function's contract.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_pairing_start: on_request and on_result are required",
                out_error,
            );
        }
        return std::ptr::null_mut();
    }
    if port == 0 {
        // SAFETY: `out_error` is null or writable, per this function's contract.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_pairing_start: port must not be zero",
                out_error,
            );
        }
        return std::ptr::null_mut();
    }
    // SAFETY: `host` is null or NUL-terminated per the contract.
    let host = match unsafe { read_string(host, MAX_HOST_BYTES, "host") } {
        Ok(value) if !value.trim().is_empty() => value.trim().to_owned(),
        Ok(_) => {
            // SAFETY: `out_error` is null or writable.
            unsafe {
                fail(
                    OYNA_ERROR_INVALID_ARGUMENT,
                    "oyna_pairing_start: host must not be empty",
                    out_error,
                );
            }
            return std::ptr::null_mut();
        }
        Err(message) => {
            // SAFETY: `out_error` is null or writable.
            unsafe { fail(OYNA_ERROR_INVALID_ARGUMENT, &message, out_error) };
            return std::ptr::null_mut();
        }
    };
    // SAFETY: non-null or null, per this function's contract.
    let Some(identity) = (unsafe { identity.as_ref() }) else {
        // SAFETY: `out_error` is null or writable.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_pairing_start: identity is required",
                out_error,
            );
        }
        return std::ptr::null_mut();
    };
    let runtime = match crate::session::runtime() {
        Ok(runtime) => runtime,
        Err(message) => {
            // SAFETY: `out_error` is null or writable.
            unsafe {
                fail(
                    OYNA_ERROR_INTERNAL,
                    &format!("could not create the pairing runtime: {message}"),
                    out_error,
                );
            }
            return std::ptr::null_mut();
        }
    };

    let shared = Arc::new(PairingShared {
        cancelled: AtomicBool::new(false),
        prompt: Mutex::new(None),
        local_choice: Mutex::new(None),
        downgraded: AtomicBool::new(false),
        on_request,
        on_result,
        user_data: user_data.addr(),
    });
    runtime.spawn(run_pairing(
        Arc::clone(&shared),
        Arc::clone(&identity.runtime),
        host,
        port,
    ));
    Box::into_raw(Box::new(OynaPairing { shared }))
}

async fn run_pairing(
    shared: Arc<PairingShared>,
    device: Arc<DeviceRuntime>,
    host: String,
    port: u16,
) {
    let address = format!("{host}:{port}");
    tracing::info!(%host, port, "pairing with a host");
    let prompt = FfiPrompt {
        shared: Arc::clone(&shared),
    };
    let stream = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&address)).await {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            let detail = format!("could not reach {address}: {error}");
            tracing::info!(%host, %detail, "pairing ended");
            shared.emit_result(OYNA_PAIRING_FAILED, Some(&detail));
            return;
        }
        Err(_) => {
            let detail = "the host did not answer".to_owned();
            tracing::info!(%host, %detail, "pairing ended");
            shared.emit_result(OYNA_PAIRING_FAILED, Some(&detail));
            return;
        }
    };

    match oyna_device::pair_with_choice(stream, &device, &prompt).await {
        Ok((peer, tier)) => {
            let local = shared.local_choice.lock().ok().and_then(|guard| *guard);
            let downgraded = local.is_some_and(|chosen| tier < chosen);
            shared.downgraded.store(downgraded, Ordering::Release);
            tracing::info!(device = %peer.name, ?tier, downgraded, "paired with a host");
            let status = match tier {
                PairingTier::Once => OYNA_PAIRING_PAIRED_ONCE,
                PairingTier::Saved => OYNA_PAIRING_PAIRED,
                PairingTier::Mine => OYNA_PAIRING_PAIRED_MINE,
            };
            shared.emit_result(status, None);
        }
        Err(oyna_device::DeviceError::Declined) => {
            tracing::info!(%host, "the comparison was declined");
            shared.emit_result(OYNA_PAIRING_DECLINED, Some("the comparison was declined"));
        }
        // The Mac closes the connection when it has no open offer, or when the
        // offer was already used. Rustls reports that as an unexpected EOF, so
        // show the rule the person needs instead of the TLS diagnostic.
        Err(oyna_device::DeviceError::Io(error)) if is_closed(&error) => {
            let detail = closed_pairing_detail();
            tracing::info!(%host, %detail, "the host closed the pairing connection");
            shared.emit_result(OYNA_PAIRING_DECLINED, Some(detail));
        }
        Err(error) => {
            let detail = error.to_string();
            tracing::info!(%host, %detail, "pairing ended");
            shared.emit_result(OYNA_PAIRING_FAILED, Some(&detail));
        }
    }
}

/// Whether the host hung up instead of answering the pairing exchange.
fn is_closed(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
    )
}

/// What to tell the person when the Mac closes a pairing attempt.
fn closed_pairing_detail() -> &'static str {
    "The Mac closed the pairing connection. On the Mac, choose Oyna → Pair a Device…, \
     then try again within two minutes; each offer works once."
}

/// Answer the comparison window.
///
/// `choice` is `OYNA_PAIR_*`; `code` is read only for `OYNA_PAIR_ENTER_CODE`.
///
/// # Safety
///
/// `pairing` must be null or a live handle; `code` null or NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_pairing_answer(
    pairing: *mut OynaPairing,
    choice: i32,
    code: *const c_char,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(pairing) = (unsafe { pairing.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_pairing_answer: pairing is required",
        );
    };
    let (answer, local_tier) = match choice {
        OYNA_PAIR_ACCEPT => (
            PairingAnswer::Accept(PairingTier::Saved),
            Some(PairingTier::Saved),
        ),
        OYNA_PAIR_ACCEPT_MINE => (
            PairingAnswer::Accept(PairingTier::Mine),
            Some(PairingTier::Mine),
        ),
        OYNA_PAIR_ACCEPT_ONCE => (
            PairingAnswer::Accept(PairingTier::Once),
            Some(PairingTier::Once),
        ),
        OYNA_PAIR_REJECT => (PairingAnswer::Reject, None),
        OYNA_PAIR_ENTER_CODE => {
            // SAFETY: `code` is null or NUL-terminated per the contract.
            match unsafe { read_string(code, MAX_CODE_BYTES, "code") } {
                Ok(value) if !value.trim().is_empty() => (PairingAnswer::EnterCode(value), None),
                Ok(_) => {
                    return fail_message(
                        OYNA_ERROR_INVALID_ARGUMENT,
                        "oyna_pairing_answer: a code is required",
                    );
                }
                Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
            }
        }
        _ => {
            return fail_message(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_pairing_answer: unknown choice",
            );
        }
    };
    if let Ok(mut guard) = pairing.shared.local_choice.lock() {
        *guard = local_tier;
    }
    let Some(sender) = pairing.shared.lock_prompt().take() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the pairing comparison is no longer open",
        );
    };
    let _ = sender.send(answer);
    OYNA_OK
}

/// Returns `1` when the resolved pairing tier was lower than what this side
/// chose (for example, this side chose My Devices and the peer chose Save or
/// Just This Once), `0` otherwise.
///
/// # Safety
///
/// `pairing` must be null or a live handle from [`oyna_pairing_start`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_pairing_was_downgraded(pairing: *const OynaPairing) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(pairing) = (unsafe { pairing.as_ref() }) else {
        return 0;
    };
    i32::from(pairing.shared.downgraded.load(Ordering::Acquire))
}

/// Cancel the attempt and free the handle. Safe to call with null.
///
/// Prefer answering with `OYNA_PAIR_REJECT` and freeing after the result: this
/// drops an unanswered prompt immediately and suppresses any later callback.
///
/// # Safety
///
/// `pairing` must be null or a pointer from [`oyna_pairing_start`] not yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_pairing_free(pairing: *mut OynaPairing) {
    if pairing.is_null() {
        return;
    }
    // SAFETY: non-null and produced by `Box::into_raw` in start.
    let pairing = unsafe { Box::from_raw(pairing) };
    pairing.shared.cancelled.store(true, Ordering::Release);
    pairing.shared.lock_prompt().take();
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_pairing_connection_is_explained() {
        for kind in [
            std::io::ErrorKind::UnexpectedEof,
            std::io::ErrorKind::ConnectionAborted,
            std::io::ErrorKind::ConnectionReset,
        ] {
            let error = std::io::Error::new(kind, "peer closed");
            assert!(is_closed(&error), "{kind:?}");
        }
        let error = std::io::Error::new(std::io::ErrorKind::TimedOut, "slow");
        assert!(!is_closed(&error));
    }

    #[test]
    fn the_closed_pairing_detail_names_the_two_minute_rule() {
        let detail = closed_pairing_detail();
        assert!(detail.contains("Pair a Device"));
        assert!(detail.contains("two minutes"));
        assert!(detail.contains("once"));
    }
}
