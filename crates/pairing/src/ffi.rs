//! C ABI for the pairing v2 state machine.
//!
//! Swift and Kotlin use this instead of re-implementing CPace. The functions
//! are synchronous and copy into caller buffers; they never retain a caller
//! pointer. A context is only valid for one pairing run and must be released
//! with [`pair_v2_ctx_free`].

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::ffi::{CStr, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr;
use std::slice;

use crate::PairingError;
use crate::v2::{PairV2ClientState, PairV2ServerState};

const STATUS_OK: i32 = 0;
const STATUS_INVALID: i32 = -1;
const STATUS_STATE: i32 = -2;
const STATUS_CONFIRM: i32 = -3;
const STATUS_MALFORMED: i32 = -4;
const STATUS_INCOMPATIBLE: i32 = -5;
const STATUS_INTERNAL: i32 = -6;
const STATUS_PIN_POLICY: i32 = -7;

/// Opaque context. The C header declares `struct pair_v2_ctx`.
pub struct PairV2Context {
    inner: Inner,
}

enum Inner {
    Client(Box<PairV2ClientState>),
    Server(Box<PairV2ServerState>),
}

impl std::fmt::Debug for PairV2Context {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("PairV2Context")
    }
}

fn status(error: &PairingError) -> i32 {
    match error {
        PairingError::ConfirmMismatch => STATUS_CONFIRM,
        PairingError::MalformedMessage(_) => STATUS_MALFORMED,
        PairingError::LegacyRejected | PairingError::UnsupportedVersion(_) => STATUS_INCOMPATIBLE,
        PairingError::UnexpectedProtocol => STATUS_STATE,
        PairingError::PinExpired | PairingError::TooManyAttempts => STATUS_PIN_POLICY,
        PairingError::InvalidPin | PairingError::InvalidCode => STATUS_INVALID,
        _ => STATUS_INTERNAL,
    }
}

fn invalid() -> i32 {
    STATUS_INVALID
}

/// Reads a 32-byte channel binding from a C pointer.
///
/// # Safety
///
/// `binding` must point to at least 32 readable bytes for the call.
unsafe fn read_binding(binding: *const u8) -> Option<[u8; 32]> {
    if binding.is_null() {
        return None;
    }
    // SAFETY: the caller contract guarantees 32 readable bytes.
    let bytes = unsafe { slice::from_raw_parts(binding, 32) };
    let mut out = [0u8; 32];
    out.copy_from_slice(bytes);
    Some(out)
}

/// Copies a byte slice into a caller buffer.
///
/// # Safety
///
/// `out` must be valid for writes of `capacity` bytes, and `out_len` must be a
/// valid pointer.
unsafe fn copy_out(bytes: &[u8], out: *mut u8, capacity: usize, out_len: *mut usize) -> i32 {
    if out.is_null() || out_len.is_null() || capacity < bytes.len() {
        return invalid();
    }
    // SAFETY: checked above and guaranteed by the caller contract.
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
        *out_len = bytes.len();
    }
    STATUS_OK
}

/// Creates a client context. Returns null on invalid input.
///
/// # Safety
///
/// `pin` and `client_id` must be valid NUL-terminated UTF-8 strings, and
/// `binding` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_client_new(
    pin: *const c_char,
    client_id: *const c_char,
    binding: *const u8,
) -> *mut PairV2Context {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if pin.is_null() || client_id.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: the caller contract guarantees valid NUL-terminated strings.
        let Ok(pin) = (unsafe { CStr::from_ptr(pin) }).to_str() else {
            return ptr::null_mut();
        };
        // SAFETY: same contract as above.
        let Ok(client_id) = (unsafe { CStr::from_ptr(client_id) }).to_str() else {
            return ptr::null_mut();
        };
        // SAFETY: the caller contract guarantees 32 readable bytes.
        let Some(binding) = (unsafe { read_binding(binding) }) else {
            return ptr::null_mut();
        };
        match PairV2ClientState::start(pin, client_id, &binding) {
            Ok(state) => Box::into_raw(Box::new(PairV2Context {
                inner: Inner::Client(Box::new(state)),
            })),
            Err(_) => ptr::null_mut(),
        }
    }));
    result.unwrap_or(ptr::null_mut())
}

/// Copies the client hello frame. Returns a status code.
///
/// # Safety
///
/// `context` must come from [`pair_v2_client_new`] and not be freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_client_hello(
    context: *mut PairV2Context,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() {
            return invalid();
        }
        // SAFETY: the caller contract guarantees a live context.
        let context = unsafe { &*context };
        let Inner::Client(state) = &context.inner else {
            return STATUS_STATE;
        };
        // SAFETY: passed through to the checked copy helper.
        unsafe { copy_out(state.hello_frame(), out, capacity, out_len) }
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Processes the server reply, writes the client confirmation and token.
///
/// # Safety
///
/// `context` must be live, `server_reply` must point to `len` readable bytes,
/// `out_confirm` to `capacity` writable bytes, and `out_token` to 32 writable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_client_finish(
    context: *mut PairV2Context,
    server_reply: *const u8,
    len: usize,
    out_confirm: *mut u8,
    capacity: usize,
    out_len: *mut usize,
    out_token: *mut u8,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || server_reply.is_null() || out_token.is_null() {
            return invalid();
        }
        // SAFETY: the caller contract guarantees a live context.
        let context = unsafe { &mut *context };
        let Inner::Client(state) = &mut context.inner else {
            return STATUS_STATE;
        };
        // SAFETY: the caller contract guarantees `len` readable bytes.
        let reply = unsafe { slice::from_raw_parts(server_reply, len) };
        match state.finish(reply) {
            Ok(confirm) => {
                // SAFETY: checked by the helper.
                let status = unsafe { copy_out(&confirm, out_confirm, capacity, out_len) };
                if status != STATUS_OK {
                    return status;
                }
                let Some(token) = state.token() else {
                    return STATUS_STATE;
                };
                // SAFETY: the caller contract guarantees 32 writable bytes.
                unsafe { ptr::copy_nonoverlapping(token.as_ptr(), out_token, 32) };
                STATUS_OK
            }
            Err(error) => status(&error),
        }
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Verifies the server confirmation.
///
/// # Safety
///
/// `context` must be live and `server_confirm` must point to `len` readable
/// bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_client_verify(
    context: *mut PairV2Context,
    server_confirm: *const u8,
    len: usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || server_confirm.is_null() {
            return invalid();
        }
        // SAFETY: the caller contract guarantees a live context.
        let context = unsafe { &mut *context };
        let Inner::Client(state) = &mut context.inner else {
            return STATUS_STATE;
        };
        // SAFETY: the caller contract guarantees `len` readable bytes.
        let confirm = unsafe { slice::from_raw_parts(server_confirm, len) };
        match state.verify(confirm) {
            Ok(()) => STATUS_OK,
            Err(error) => status(&error),
        }
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Creates a server context. Returns null on invalid input.
///
/// # Safety
///
/// `pin` must be a valid NUL-terminated UTF-8 string and `binding` must point
/// to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_server_new(
    pin: *const c_char,
    binding: *const u8,
) -> *mut PairV2Context {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if pin.is_null() {
            return ptr::null_mut();
        }
        // SAFETY: the caller contract guarantees a valid NUL-terminated string.
        let Ok(pin) = (unsafe { CStr::from_ptr(pin) }).to_str() else {
            return ptr::null_mut();
        };
        // SAFETY: the caller contract guarantees 32 readable bytes.
        let Some(binding) = (unsafe { read_binding(binding) }) else {
            return ptr::null_mut();
        };
        match PairV2ServerState::new(pin, &binding) {
            Ok(state) => Box::into_raw(Box::new(PairV2Context {
                inner: Inner::Server(Box::new(state)),
            })),
            Err(_) => ptr::null_mut(),
        }
    }));
    result.unwrap_or(ptr::null_mut())
}

/// Parses the client hello and writes the server reply.
///
/// # Safety
///
/// `context` must be live, `hello` must point to `len` readable bytes, and
/// `out` to `capacity` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_server_reply(
    context: *mut PairV2Context,
    hello: *const u8,
    len: usize,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || hello.is_null() {
            return invalid();
        }
        // SAFETY: the caller contract guarantees a live context.
        let context = unsafe { &mut *context };
        let Inner::Server(state) = &mut context.inner else {
            return STATUS_STATE;
        };
        // SAFETY: the caller contract guarantees `len` readable bytes.
        let hello = unsafe { slice::from_raw_parts(hello, len) };
        match state.respond(hello) {
            Ok(reply) => {
                // SAFETY: checked by the helper.
                unsafe { copy_out(&reply, out, capacity, out_len) }
            }
            Err(error) => status(&error),
        }
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Verifies the client confirmation, writes the server confirmation, token and
/// client id.
///
/// # Safety
///
/// `context` must be live, `confirm` must point to `len` readable bytes, and
/// all output pointers must be valid for the given capacities.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_server_verify(
    context: *mut PairV2Context,
    confirm: *const u8,
    len: usize,
    out_confirm: *mut u8,
    capacity: usize,
    out_len: *mut usize,
    out_token: *mut u8,
    out_client_id: *mut c_char,
    client_id_capacity: usize,
) -> i32 {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context.is_null() || confirm.is_null() || out_token.is_null() || out_client_id.is_null()
        {
            return invalid();
        }
        // SAFETY: the caller contract guarantees a live context.
        let context = unsafe { &mut *context };
        let Inner::Server(state) = &mut context.inner else {
            return STATUS_STATE;
        };
        // SAFETY: the caller contract guarantees `len` readable bytes.
        let confirm = unsafe { slice::from_raw_parts(confirm, len) };
        let server_confirm = match state.verify(confirm) {
            Ok(frame) => frame,
            Err(error) => return status(&error),
        };
        let Some(token) = state.token() else {
            return STATUS_STATE;
        };
        let Some(client_id) = state.client_id() else {
            return STATUS_STATE;
        };
        let bytes = client_id.as_bytes();
        let needed = bytes.len() + 1;
        if client_id_capacity < needed {
            return invalid();
        }
        // SAFETY: checked by the helper.
        let status = unsafe { copy_out(&server_confirm, out_confirm, capacity, out_len) };
        if status != STATUS_OK {
            return status;
        }
        // SAFETY: capacities checked above and by the caller contract.
        unsafe {
            ptr::copy_nonoverlapping(token.as_ptr(), out_token, 32);
            ptr::copy_nonoverlapping(bytes.as_ptr(), out_client_id.cast::<u8>(), bytes.len());
            *out_client_id.add(bytes.len()) = 0;
        }
        STATUS_OK
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Releases a context. Passing null is allowed.
///
/// # Safety
///
/// `context` must come from a `pair_v2_*_new` function and must not be used
/// afterwards. It must not be freed twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pair_v2_ctx_free(context: *mut PairV2Context) {
    if context.is_null() {
        return;
    }
    // SAFETY: the caller contract guarantees a pointer from Box::into_raw.
    drop(unsafe { Box::from_raw(context) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    const PIN: &str = "482190";
    const CLIENT_ID: &str = "client-0001";

    #[test]
    fn c_abi_round_trip() {
        let pin = CString::new(PIN).unwrap();
        let client_id = CString::new(CLIENT_ID).unwrap();
        let binding = [0x11u8; 32];
        // SAFETY: the pointers come from live CString/binding values.
        let client =
            unsafe { pair_v2_client_new(pin.as_ptr(), client_id.as_ptr(), binding.as_ptr()) };
        // SAFETY: the pointers come from live CString/binding values.
        let server = unsafe { pair_v2_server_new(pin.as_ptr(), binding.as_ptr()) };
        assert!(!client.is_null());
        assert!(!server.is_null());

        let mut hello = [0u8; 128];
        let mut hello_len = 0usize;
        // SAFETY: `client` is live and `hello` has room for the frame.
        let status = unsafe {
            pair_v2_client_hello(client, hello.as_mut_ptr(), hello.len(), &raw mut hello_len)
        };
        assert_eq!(status, STATUS_OK);
        assert_eq!(hello_len, 6 + CLIENT_ID.len() + 48);

        let mut reply = [0u8; 64];
        let mut reply_len = 0usize;
        // SAFETY: `server` is live and `reply` has room for the frame.
        let status = unsafe {
            pair_v2_server_reply(
                server,
                hello.as_ptr(),
                hello_len,
                reply.as_mut_ptr(),
                reply.len(),
                &raw mut reply_len,
            )
        };
        assert_eq!(status, STATUS_OK);
        assert_eq!(reply_len, 37);

        let mut client_confirm = [0u8; 64];
        let mut client_confirm_len = 0usize;
        let mut client_token = [0u8; 32];
        // SAFETY: `client` is live and every output buffer is large enough.
        let status = unsafe {
            pair_v2_client_finish(
                client,
                reply.as_ptr(),
                reply_len,
                client_confirm.as_mut_ptr(),
                client_confirm.len(),
                &raw mut client_confirm_len,
                client_token.as_mut_ptr(),
            )
        };
        assert_eq!(status, STATUS_OK);

        let mut server_confirm = [0u8; 64];
        let mut server_confirm_len = 0usize;
        let mut server_token = [0u8; 32];
        let mut out_client_id = [0u8; 64];
        // SAFETY: `server` is live and every output buffer is large enough.
        let status = unsafe {
            pair_v2_server_verify(
                server,
                client_confirm.as_ptr(),
                client_confirm_len,
                server_confirm.as_mut_ptr(),
                server_confirm.len(),
                &raw mut server_confirm_len,
                server_token.as_mut_ptr(),
                out_client_id.as_mut_ptr().cast::<c_char>(),
                out_client_id.len(),
            )
        };
        assert_eq!(status, STATUS_OK);
        assert_eq!(client_token, server_token);

        // SAFETY: `client` is live and the frame was returned by the server.
        let status =
            unsafe { pair_v2_client_verify(client, server_confirm.as_ptr(), server_confirm_len) };
        assert_eq!(status, STATUS_OK);

        // SAFETY: both pointers came from the `_new` functions and are not used
        // after this point.
        unsafe {
            pair_v2_ctx_free(client);
            pair_v2_ctx_free(server);
        }
    }
}
