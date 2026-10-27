//! JNI bridge for the pairing v2 (`OPA2`) state machine.
//!
//! Exposes the same client and server operations as `include/pairing_v2.h` to
//! `dev.orchardpane.mobile.PairingV2Native` so Android and JVM callers use the
//! Rust CPace and HKDF/HMAC implementation directly without re-implementing
//! cryptography in Kotlin.
//!
//! Memory-safety contract:
//! * No JVM array is ever pinned (`GetByteArrayElements` / `GetPrimitiveArrayCritical`
//!   are never called); all inputs and outputs are copied via `GetByteArrayRegion` /
//!   `SetByteArrayRegion`.
//! * No caller pointer is retained past a single JNI call.
//! * Secret buffers (`pin`, `token`, key-schedule material) are wrapped in
//!   [`Zeroizing`] or explicitly zeroized before returning.
//! * Context handles are owned by a Kotlin `AutoCloseable` wrapper and freed
//!   deterministically via [`Java_dev_orchardpane_mobile_PairingV2Native_nativeCtxFree`].

#![allow(unsafe_code, clippy::missing_safety_doc, unreachable_pub)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use jni::JNIEnv;
use jni::objects::{JByteArray, JIntArray, JObject};
use jni::sys::{jbyte, jbyteArray, jint, jlong};
use sha2::Sha256;
use zeroize::{Zeroize, Zeroizing};

use crate::PairingError;
use crate::v2::{
    MAX_CLIENT_ID_LEN, OPA2_VERSION, PAKE_STEP1_LEN, PAKE_STEP2_LEN, PairV2ClientState,
    PairV2ServerState,
};

/// Operation succeeded.
pub const STATUS_OK: i32 = 0;
/// Invalid argument (null array, bad length, non-UTF-8 or invalid PIN/client id).
pub const STATUS_INVALID: i32 = -1;
/// State machine called out of order.
pub const STATUS_STATE: i32 = -2;
/// Peer confirmation MAC mismatch (wrong PIN or MITM certificate mismatch).
pub const STATUS_CONFIRM: i32 = -3;
/// Peer sent a malformed or truncated frame or invalid PAKE point.
pub const STATUS_MALFORMED: i32 = -4;
/// Incompatible protocol version or legacy `OPA1` rejected.
pub const STATUS_INCOMPATIBLE: i32 = -5;
/// Internal crypto/derivation error or caught panic.
pub const STATUS_INTERNAL: i32 = -6;
/// PIN policy rejected the attempt (expired, already used, or too many attempts).
pub const STATUS_PIN_POLICY: i32 = -7;

const CONTEXT_DOMAIN: &[u8] = b"orchardpane-pair-v2 context";
const TRANSCRIPT_DOMAIN: &[u8] = b"orchardpane-pair-v2 transcript";
const LABEL_CLIENT_CONFIRM: &[u8] = b"orchardpane-pair-v2 client-confirm";
const LABEL_SERVER_CONFIRM: &[u8] = b"orchardpane-pair-v2 server-confirm";
const LABEL_TOKEN: &[u8] = b"orchardpane-paired-token-v2";
const CLIENT_CONFIRM_INPUT: &[u8] = b"client-confirm";
const SERVER_CONFIRM_INPUT: &[u8] = b"server-confirm";
const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// Opaque JNI context owning either a client or server pairing v2 state machine.
pub struct JniPairV2Context {
    inner: JniInner,
}

enum JniInner {
    Client(Box<PairV2ClientState>),
    Server(Box<PairV2ServerState>),
}

impl std::fmt::Debug for JniPairV2Context {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("JniPairV2Context")
    }
}

fn map_status(error: &PairingError) -> i32 {
    match error {
        PairingError::ConfirmMismatch | PairingError::AuthenticationRejected => STATUS_CONFIRM,
        PairingError::MalformedMessage(_) => STATUS_MALFORMED,
        PairingError::LegacyRejected | PairingError::UnsupportedVersion(_) => STATUS_INCOMPATIBLE,
        PairingError::UnexpectedProtocol => STATUS_STATE,
        PairingError::PinExpired | PairingError::TooManyAttempts => STATUS_PIN_POLICY,
        PairingError::InvalidPin | PairingError::InvalidCode => STATUS_INVALID,
        _ => STATUS_INTERNAL,
    }
}

fn write_status(env: &JNIEnv<'_>, status_out: &JIntArray<'_>, code: i32) {
    if !status_out.is_null() {
        let _ = env.set_int_array_region(status_out, 0, &[code]);
    }
}

fn copy_zeroizing_bytes(env: &JNIEnv<'_>, array: &JByteArray<'_>) -> Option<Zeroizing<Vec<u8>>> {
    if array.is_null() {
        return None;
    }
    env.convert_byte_array(array).ok().map(Zeroizing::new)
}

fn copy_bytes(env: &JNIEnv<'_>, array: &JByteArray<'_>) -> Option<Vec<u8>> {
    if array.is_null() {
        return None;
    }
    env.convert_byte_array(array).ok()
}

fn copy_binding(env: &JNIEnv<'_>, array: &JByteArray<'_>) -> Option<[u8; 32]> {
    let bytes = copy_bytes(env, array)?;
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Some(out)
}

fn write_byte_region(env: &JNIEnv<'_>, target: &JByteArray<'_>, bytes: &[u8]) -> bool {
    if target.is_null() {
        return false;
    }
    let Ok(len) = env.get_array_length(target) else {
        return false;
    };
    let Ok(len) = usize::try_from(len) else {
        return false;
    };
    if len < bytes.len() {
        return false;
    }
    let mut signed = Zeroizing::new(vec![0 as jbyte; bytes.len()]);
    for (dst, src) in signed.iter_mut().zip(bytes.iter()) {
        *dst = (*src).cast_signed();
    }
    env.set_byte_array_region(target, 0, &signed).is_ok()
}

fn slice_to_jbyte_array(env: &JNIEnv<'_>, status_out: &JIntArray<'_>, bytes: &[u8]) -> jbyteArray {
    if let Ok(array) = env.byte_array_from_slice(bytes) {
        write_status(env, status_out, STATUS_OK);
        array.into_raw()
    } else {
        write_status(env, status_out, STATUS_INTERNAL);
        std::ptr::null_mut()
    }
}

/// Creates a client `OPA2` state machine and returns an opaque native handle
/// (`0` on failure, writing the status code into `status_out[0]`).
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeClientNew(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    pin: JByteArray<'_>,
    client_id: JByteArray<'_>,
    binding: JByteArray<'_>,
    status_out: JIntArray<'_>,
) -> jlong {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(pin_bytes) = copy_zeroizing_bytes(&env, &pin) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Some(client_id_bytes) = copy_bytes(&env, &client_id) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Some(binding_arr) = copy_binding(&env, &binding) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Ok(pin_str) = std::str::from_utf8(&pin_bytes) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Ok(client_id_str) = std::str::from_utf8(&client_id_bytes) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        match PairV2ClientState::start(pin_str, client_id_str, &binding_arr) {
            Ok(state) => {
                write_status(&env, &status_out, STATUS_OK);
                Box::into_raw(Box::new(JniPairV2Context {
                    inner: JniInner::Client(Box::new(state)),
                })) as jlong
            }
            Err(error) => {
                write_status(&env, &status_out, map_status(&error));
                0
            }
        }
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        0
    })
}

/// Returns a freshly allocated `ByteArray` containing the `OPA2` client hello frame.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeClientHello(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
    status_out: JIntArray<'_>,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context == 0 {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        }
        // SAFETY: `context` was allocated by `nativeClientNew` and the Kotlin
        // `AutoCloseable` owner synchronizes access and guarantees liveness.
        let ctx = unsafe { &*(context as *const JniPairV2Context) };
        let JniInner::Client(state) = &ctx.inner else {
            write_status(&env, &status_out, STATUS_STATE);
            return std::ptr::null_mut();
        };
        slice_to_jbyte_array(&env, &status_out, state.hello_frame())
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        std::ptr::null_mut()
    })
}

/// Processes the 37-byte `OPA2` server reply frame, copies the 32-byte derived
/// token into `token_out`, and returns the 36-byte `OPC2` client confirmation frame.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeClientFinish(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
    server_reply: JByteArray<'_>,
    token_out: JByteArray<'_>,
    status_out: JIntArray<'_>,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context == 0 {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        }
        let Some(reply_bytes) = copy_bytes(&env, &server_reply) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        };
        // SAFETY: `context` was allocated by `nativeClientNew` and the Kotlin
        // `AutoCloseable` owner synchronizes access and guarantees liveness.
        let ctx = unsafe { &mut *(context as *mut JniPairV2Context) };
        let JniInner::Client(state) = &mut ctx.inner else {
            write_status(&env, &status_out, STATUS_STATE);
            return std::ptr::null_mut();
        };
        match state.finish(&reply_bytes) {
            Ok(confirm_frame) => {
                let Some(token) = state.token() else {
                    write_status(&env, &status_out, STATUS_STATE);
                    return std::ptr::null_mut();
                };
                if !write_byte_region(&env, &token_out, token) {
                    write_status(&env, &status_out, STATUS_INVALID);
                    return std::ptr::null_mut();
                }
                slice_to_jbyte_array(&env, &status_out, &confirm_frame)
            }
            Err(error) => {
                write_status(&env, &status_out, map_status(&error));
                std::ptr::null_mut()
            }
        }
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        std::ptr::null_mut()
    })
}

/// Verifies the 36-byte `OPS2` server confirmation frame. Returns `STATUS_OK` (0)
/// on success or a negative status code on failure.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeClientVerify(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
    server_confirm: JByteArray<'_>,
) -> jint {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context == 0 {
            return STATUS_INVALID;
        }
        let Some(confirm_bytes) = copy_bytes(&env, &server_confirm) else {
            return STATUS_INVALID;
        };
        // SAFETY: `context` was allocated by `nativeClientNew` and the Kotlin
        // `AutoCloseable` owner synchronizes access and guarantees liveness.
        let ctx = unsafe { &mut *(context as *mut JniPairV2Context) };
        let JniInner::Client(state) = &mut ctx.inner else {
            return STATUS_STATE;
        };
        match state.verify(&confirm_bytes) {
            Ok(()) => STATUS_OK,
            Err(error) => map_status(&error),
        }
    }));
    result.unwrap_or(STATUS_INTERNAL)
}

/// Creates a server `OPA2` state machine for one PIN and one 32-byte certificate binding.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeServerNew(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    pin: JByteArray<'_>,
    binding: JByteArray<'_>,
    status_out: JIntArray<'_>,
) -> jlong {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(pin_bytes) = copy_zeroizing_bytes(&env, &pin) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Some(binding_arr) = copy_binding(&env, &binding) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        let Ok(pin_str) = std::str::from_utf8(&pin_bytes) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return 0;
        };
        match PairV2ServerState::new(pin_str, &binding_arr) {
            Ok(state) => {
                write_status(&env, &status_out, STATUS_OK);
                Box::into_raw(Box::new(JniPairV2Context {
                    inner: JniInner::Server(Box::new(state)),
                })) as jlong
            }
            Err(error) => {
                write_status(&env, &status_out, map_status(&error));
                0
            }
        }
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        0
    })
}

/// Parses the client `OPA2` hello frame and returns the 37-byte `OPA2` server reply frame.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeServerReply(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
    client_hello: JByteArray<'_>,
    status_out: JIntArray<'_>,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context == 0 {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        }
        let Some(hello_bytes) = copy_bytes(&env, &client_hello) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        };
        // SAFETY: `context` was allocated by `nativeServerNew` and the Kotlin
        // `AutoCloseable` owner synchronizes access and guarantees liveness.
        let ctx = unsafe { &mut *(context as *mut JniPairV2Context) };
        let JniInner::Server(state) = &mut ctx.inner else {
            write_status(&env, &status_out, STATUS_STATE);
            return std::ptr::null_mut();
        };
        match state.respond(&hello_bytes) {
            Ok(reply_frame) => slice_to_jbyte_array(&env, &status_out, &reply_frame),
            Err(error) => {
                write_status(&env, &status_out, map_status(&error));
                std::ptr::null_mut()
            }
        }
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        std::ptr::null_mut()
    })
}

/// Verifies the 36-byte `OPC2` client confirmation frame, copies the 32-byte
/// derived token into `token_out` and the validated `client_id` into
/// `client_id_out` (with its length in `client_id_len_out[0]`), and returns the
/// 36-byte `OPS2` server confirmation frame.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeServerVerify(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
    client_confirm: JByteArray<'_>,
    token_out: JByteArray<'_>,
    client_id_out: JByteArray<'_>,
    client_id_len_out: JIntArray<'_>,
    status_out: JIntArray<'_>,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        if context == 0 {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        }
        let Some(confirm_bytes) = copy_bytes(&env, &client_confirm) else {
            write_status(&env, &status_out, STATUS_INVALID);
            return std::ptr::null_mut();
        };
        // SAFETY: `context` was allocated by `nativeServerNew` and the Kotlin
        // `AutoCloseable` owner synchronizes access and guarantees liveness.
        let ctx = unsafe { &mut *(context as *mut JniPairV2Context) };
        let JniInner::Server(state) = &mut ctx.inner else {
            write_status(&env, &status_out, STATUS_STATE);
            return std::ptr::null_mut();
        };
        match state.verify(&confirm_bytes) {
            Ok(server_confirm_frame) => {
                let Some(token) = state.token() else {
                    write_status(&env, &status_out, STATUS_STATE);
                    return std::ptr::null_mut();
                };
                let Some(client_id) = state.client_id() else {
                    write_status(&env, &status_out, STATUS_STATE);
                    return std::ptr::null_mut();
                };
                let id_bytes = client_id.as_bytes();
                let Ok(id_len_i32) = i32::try_from(id_bytes.len()) else {
                    write_status(&env, &status_out, STATUS_INVALID);
                    return std::ptr::null_mut();
                };
                if !write_byte_region(&env, &token_out, token)
                    || !write_byte_region(&env, &client_id_out, id_bytes)
                    || client_id_len_out.is_null()
                    || env
                        .set_int_array_region(&client_id_len_out, 0, &[id_len_i32])
                        .is_err()
                {
                    write_status(&env, &status_out, STATUS_INVALID);
                    return std::ptr::null_mut();
                }
                slice_to_jbyte_array(&env, &status_out, &server_confirm_frame)
            }
            Err(error) => {
                write_status(&env, &status_out, map_status(&error));
                std::ptr::null_mut()
            }
        }
    }));
    result.unwrap_or_else(|_| {
        write_status(&env, &status_out, STATUS_INTERNAL);
        std::ptr::null_mut()
    })
}

/// Releases a client or server context allocated by `nativeClientNew` or
/// `nativeServerNew`. Passing `0` is a no-op.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeCtxFree(
    _env: JNIEnv<'_>,
    _class: JObject<'_>,
    context: jlong,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if context != 0 {
            // SAFETY: `context` was created by `Box::into_raw` in `nativeClientNew`
            // or `nativeServerNew`, and the Kotlin `AutoCloseable` wrapper
            // guarantees it is freed at most once and never accessed afterwards.
            drop(unsafe { Box::from_raw(context as *mut JniPairV2Context) });
        }
    }));
}

/// Computes the deterministic `OPA2` context, transcript, HKDF key schedule, and
/// confirmation tags for given fixed inputs (used to verify the golden vector in
/// `docs/design/pairing-v2.md` §2.7 through JNI without re-implementing HKDF/HMAC
/// in Kotlin).
///
/// Output layout:
/// `[ctx_len:u16 BE][ctx][transcript_len:u16 BE][transcript][k_client:32][k_server:32][token:32][confirm_c:32][confirm_s:32]`
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_PairingV2Native_nativeKeyScheduleVector(
    env: JNIEnv<'_>,
    _class: JObject<'_>,
    binding: JByteArray<'_>,
    client_id: JByteArray<'_>,
    pake_client: JByteArray<'_>,
    pake_server: JByteArray<'_>,
    k1: JByteArray<'_>,
    k2: JByteArray<'_>,
) -> jbyteArray {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(binding_arr) = copy_binding(&env, &binding) else {
            return std::ptr::null_mut();
        };
        let Some(client_id_bytes) = copy_bytes(&env, &client_id) else {
            return std::ptr::null_mut();
        };
        let Some(client_pake_msg) = copy_bytes(&env, &pake_client) else {
            return std::ptr::null_mut();
        };
        let Some(server_pake_msg) = copy_bytes(&env, &pake_server) else {
            return std::ptr::null_mut();
        };
        let Some(k1_bytes) = copy_zeroizing_bytes(&env, &k1) else {
            return std::ptr::null_mut();
        };
        let Some(k2_bytes) = copy_zeroizing_bytes(&env, &k2) else {
            return std::ptr::null_mut();
        };
        let Some(packed) = derive_vector_bytes(
            &binding_arr,
            &client_id_bytes,
            &client_pake_msg,
            &server_pake_msg,
            &k1_bytes,
            &k2_bytes,
        ) else {
            return std::ptr::null_mut();
        };
        match env.byte_array_from_slice(&packed) {
            Ok(array) => array.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }));
    result.unwrap_or(std::ptr::null_mut())
}

fn derive_vector_bytes(
    binding: &[u8; 32],
    client_id: &[u8],
    client_pake: &[u8],
    server_pake: &[u8],
    k1: &[u8],
    k2: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    if client_id.is_empty()
        || client_id.len() > MAX_CLIENT_ID_LEN
        || client_pake.len() != PAKE_STEP1_LEN
        || server_pake.len() != PAKE_STEP2_LEN
        || k1.len() != 32
        || k2.len() != 32
    {
        return None;
    }
    let client_id_str = std::str::from_utf8(client_id).ok()?;
    crate::v2::validate_client_id(client_id_str).ok()?;

    let mut host_id = Vec::with_capacity(64);
    for byte in binding {
        if let Some(high) = HEX_DIGITS.get(usize::from(byte >> 4)) {
            host_id.push(*high);
        }
        if let Some(low) = HEX_DIGITS.get(usize::from(byte & 0x0f)) {
            host_id.push(*low);
        }
    }
    let client_len = u8::try_from(client_id.len()).ok()?;
    let host_len = u8::try_from(host_id.len()).ok()?;

    let mut ctx = Vec::with_capacity(CONTEXT_DOMAIN.len() + 32 + 1 + client_id.len() + 1 + 64);
    ctx.extend_from_slice(CONTEXT_DOMAIN);
    ctx.extend_from_slice(binding);
    ctx.push(client_len);
    ctx.extend_from_slice(client_id);
    ctx.push(host_len);
    ctx.extend_from_slice(&host_id);

    let mut transcript = Vec::with_capacity(
        TRANSCRIPT_DOMAIN.len()
            + 1
            + 2
            + client_id.len()
            + host_id.len()
            + 32
            + client_pake.len()
            + server_pake.len(),
    );
    transcript.extend_from_slice(TRANSCRIPT_DOMAIN);
    transcript.push(OPA2_VERSION);
    transcript.push(client_len);
    transcript.extend_from_slice(client_id);
    transcript.push(host_len);
    transcript.extend_from_slice(&host_id);
    transcript.extend_from_slice(binding);
    transcript.extend_from_slice(client_pake);
    transcript.extend_from_slice(server_pake);

    let mut ikm = Zeroizing::new([0u8; 64]);
    let (ikm_first, ikm_second) = ikm.split_at_mut(32);
    ikm_first.copy_from_slice(k1);
    ikm_second.copy_from_slice(k2);
    let hkdf = Hkdf::<Sha256>::new(Some(&transcript), ikm.as_ref());
    let mut k_client = Zeroizing::new([0u8; 32]);
    let mut k_server = Zeroizing::new([0u8; 32]);
    let mut token = Zeroizing::new([0u8; 32]);
    hkdf.expand(LABEL_CLIENT_CONFIRM, &mut k_client[..]).ok()?;
    hkdf.expand(LABEL_SERVER_CONFIRM, &mut k_server[..]).ok()?;
    hkdf.expand(LABEL_TOKEN, &mut token[..]).ok()?;

    let mut mac_c = Hmac::<Sha256>::new_from_slice(&k_client[..]).ok()?;
    mac_c.update(CLIENT_CONFIRM_INPUT);
    mac_c.update(&transcript);
    let mut confirm_c: [u8; 32] = mac_c.finalize().into_bytes().into();

    let mut mac_s = Hmac::<Sha256>::new_from_slice(&k_server[..]).ok()?;
    mac_s.update(SERVER_CONFIRM_INPUT);
    mac_s.update(&transcript);
    let mut confirm_s: [u8; 32] = mac_s.finalize().into_bytes().into();

    let ctx_u16 = u16::try_from(ctx.len()).ok()?;
    let transcript_u16 = u16::try_from(transcript.len()).ok()?;
    let mut out = Zeroizing::new(Vec::with_capacity(
        2 + ctx.len() + 2 + transcript.len() + 32 * 5,
    ));
    out.extend_from_slice(&ctx_u16.to_be_bytes());
    out.extend_from_slice(&ctx);
    out.extend_from_slice(&transcript_u16.to_be_bytes());
    out.extend_from_slice(&transcript);
    out.extend_from_slice(&k_client[..]);
    out.extend_from_slice(&k_server[..]);
    out.extend_from_slice(&token[..]);
    out.extend_from_slice(&confirm_c);
    out.extend_from_slice(&confirm_s);
    confirm_c.zeroize();
    confirm_s.zeroize();
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[expect(
    clippy::indexing_slicing,
    reason = "the JNI golden-vector test slices a fixed packed result"
)]
mod tests {
    use super::*;

    const PIN: &str = "482190";
    const CLIENT_ID: &str = "client-0001";
    const BINDING: [u8; 32] = [0x11; 32];

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(out, "{byte:02x}");
        }
        out
    }

    #[test]
    fn jni_golden_vector_matches_design_spec() {
        let pake_c = [0x22u8; PAKE_STEP1_LEN];
        let pake_s = [0x33u8; PAKE_STEP2_LEN];
        let k1 = [0x44u8; 32];
        let k2 = [0x55u8; 32];
        let packed =
            derive_vector_bytes(&BINDING, CLIENT_ID.as_bytes(), &pake_c, &pake_s, &k1, &k2)
                .expect("golden vector");

        let ctx_len = usize::from(u16::from_be_bytes([packed[0], packed[1]]));
        let ctx = &packed[2..2 + ctx_len];
        let tr_offset = 2 + ctx_len;
        let tr_len = usize::from(u16::from_be_bytes([
            packed[tr_offset],
            packed[tr_offset + 1],
        ]));
        let transcript = &packed[tr_offset + 2..tr_offset + 2 + tr_len];
        let keys_offset = tr_offset + 2 + tr_len;
        let k_client = &packed[keys_offset..keys_offset + 32];
        let k_server = &packed[keys_offset + 32..keys_offset + 64];
        let token = &packed[keys_offset + 64..keys_offset + 96];
        let confirm_c = &packed[keys_offset + 96..keys_offset + 128];
        let confirm_s = &packed[keys_offset + 128..keys_offset + 160];

        assert_eq!(
            hex(ctx),
            "6f72636861726470616e652d706169722d763220636f6e7465787411111111111111111111111111111111111111111111111111111111111111110b636c69656e742d303030314031313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131"
        );
        assert_eq!(
            hex(transcript),
            "6f72636861726470616e652d706169722d7632207472616e736372697074010b636c69656e742d30303031403131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313131313111111111111111111111111111111111111111111111111111111111111111112222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222222223333333333333333333333333333333333333333333333333333333333333333"
        );
        assert_eq!(
            hex(k_client),
            "0e7cdf77fa8aa9ba86095d7f714f272fa82aacfffe7caca2340cd85ab81a0409"
        );
        assert_eq!(
            hex(k_server),
            "404338640965774d34afa81544fc23c0c1d637538dfe529a86f70dd4c825630d"
        );
        assert_eq!(
            hex(token),
            "e7d3174612a1ccb477dcc4f1f07c1ac06da82a8c37d6769b2a47efedc7c19901"
        );
        assert_eq!(
            hex(confirm_c),
            "d02e89ebf41c8b9dfb69d01db6825ce87c119351dd43f4e2e01b514eb40bca3c"
        );
        assert_eq!(
            hex(confirm_s),
            "c35b6fb5e363dca614d4a65f04c9558943651987392ff6d99bee400ca8d18f56"
        );
    }

    #[test]
    fn jni_context_round_trip_and_free() {
        let client_state = PairV2ClientState::start(PIN, CLIENT_ID, &BINDING).expect("client");
        let server_state = PairV2ServerState::new(PIN, &BINDING).expect("server");
        let client_ptr = Box::into_raw(Box::new(JniPairV2Context {
            inner: JniInner::Client(Box::new(client_state)),
        })) as jlong;
        let server_ptr = Box::into_raw(Box::new(JniPairV2Context {
            inner: JniInner::Server(Box::new(server_state)),
        })) as jlong;

        // SAFETY: Both pointers were just created above via Box::into_raw.
        unsafe {
            let client_ctx = &mut *(client_ptr as *mut JniPairV2Context);
            let server_ctx = &mut *(server_ptr as *mut JniPairV2Context);
            let JniInner::Client(c_state) = &mut client_ctx.inner else {
                panic!("expected client");
            };
            let JniInner::Server(s_state) = &mut server_ctx.inner else {
                panic!("expected server");
            };
            let hello = c_state.hello_frame().to_vec();
            let reply = s_state.respond(&hello).expect("server reply");
            let c_confirm = c_state.finish(&reply).expect("client finish");
            let s_confirm = s_state.verify(&c_confirm).expect("server verify");
            c_state.verify(&s_confirm).expect("client verify");
            assert_eq!(c_state.token(), s_state.token());
            assert_eq!(s_state.client_id(), Some(CLIENT_ID));
            drop(Box::from_raw(client_ptr as *mut JniPairV2Context));
            drop(Box::from_raw(server_ptr as *mut JniPairV2Context));
        }
    }

    #[test]
    fn status_codes_match_header() {
        assert_eq!(map_status(&PairingError::InvalidPin), STATUS_INVALID);
        assert_eq!(map_status(&PairingError::InvalidCode), STATUS_INVALID);
        assert_eq!(map_status(&PairingError::UnexpectedProtocol), STATUS_STATE);
        assert_eq!(map_status(&PairingError::ConfirmMismatch), STATUS_CONFIRM);
        assert_eq!(
            map_status(&PairingError::MalformedMessage("bad")),
            STATUS_MALFORMED
        );
        assert_eq!(
            map_status(&PairingError::LegacyRejected),
            STATUS_INCOMPATIBLE
        );
        assert_eq!(
            map_status(&PairingError::UnsupportedVersion(9)),
            STATUS_INCOMPATIBLE
        );
        assert_eq!(map_status(&PairingError::PinExpired), STATUS_PIN_POLICY);
        assert_eq!(
            map_status(&PairingError::TooManyAttempts),
            STATUS_PIN_POLICY
        );
    }
}
