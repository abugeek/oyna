//! JNI bridge for the OYN2 UDP sender, used by the Android screen host.
//!
//! The Kotlin class `oyna.abugeek.mobile.Oyn2Sender` owns one handle per
//! viewer. The sender runs its own worker thread (FEC, pacing, retransmit
//! cache), so Kotlin only hands over encoded access units and control reports.
#![expect(
    unsafe_code,
    unreachable_pub,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    reason = "this module implements the platform FFI boundary"
)]

use std::ffi::{CString, c_void};

use jni::JNIEnv;
use jni::objects::{JByteArray, JIntArray, JLongArray, JObject, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong};

use crate::ffi::{
    Opv2Decision, Opv2SenderStats, opv2_sender_feedback_ext, opv2_sender_free,
    opv2_sender_get_stats, opv2_sender_input_ack, opv2_sender_local_port, opv2_sender_nack,
    opv2_sender_new, opv2_sender_new_authenticated, opv2_sender_new_authenticated_session,
    opv2_sender_poll_input, opv2_sender_send_audio, opv2_sender_send_frame,
    opv2_sender_set_audio_redundancy, opv2_sender_set_bitrate, opv2_sender_set_delay_gradient,
    opv2_sender_set_max_bitrate,
};

const INVALID: jint = -1;

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeNew(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    session_id: jint,
    peer_ip: JString<'_>,
    peer_port: jint,
    bitrate_bps: jint,
    data_shards: jint,
    parity_shards: jint,
    queue_frames: jint,
    token: JByteArray<'_>,
    nonce: JByteArray<'_>,
) -> jlong {
    let Ok(ip) = env.get_string(&peer_ip) else {
        return 0;
    };
    let Ok(ip) = CString::new(String::from(ip)) else {
        return 0;
    };
    let (Ok(port), Ok(data_shards), Ok(parity_shards), Ok(queue_frames)) = (
        u16::try_from(peer_port),
        u8::try_from(data_shards),
        u8::try_from(parity_shards),
        u32::try_from(queue_frames),
    ) else {
        return 0;
    };
    let bitrate = u32::try_from(bitrate_bps).unwrap_or(0);
    // A null token array means a plaintext (legacy) sender.
    let token_bytes = if token.is_null() {
        None
    } else {
        match env.convert_byte_array(&token) {
            Ok(bytes) if bytes.len() == 32 => Some(bytes),
            _ => return 0,
        }
    };
    // A non-null nonce (with a token) keys the session per session.
    let nonce_bytes = if nonce.is_null() {
        None
    } else {
        match env.convert_byte_array(&nonce) {
            Ok(bytes) if bytes.len() == 16 && token_bytes.is_some() => Some(bytes),
            _ => return 0,
        }
    };
    // SAFETY: `ip`, `token_bytes` and `nonce_bytes` outlive the calls; lengths were checked.
    let handle = unsafe {
        match (token_bytes, nonce_bytes) {
            (Some(bytes), Some(nonce)) => opv2_sender_new_authenticated_session(
                session_id as u32,
                ip.as_ptr(),
                port,
                bitrate,
                data_shards,
                parity_shards,
                queue_frames,
                bytes.as_ptr(),
                bytes.len(),
                nonce.as_ptr(),
                nonce.len(),
            ),
            (Some(bytes), None) => opv2_sender_new_authenticated(
                session_id as u32,
                ip.as_ptr(),
                port,
                bitrate,
                data_shards,
                parity_shards,
                queue_frames,
                bytes.as_ptr(),
                bytes.len(),
            ),
            (None, _) => opv2_sender_new(
                session_id as u32,
                ip.as_ptr(),
                port,
                bitrate,
                data_shards,
                parity_shards,
                queue_frames,
            ),
        }
    };
    handle as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSendFrame(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    data: JByteArray<'_>,
    length: jint,
    pts_us: jint,
    keyframe: jboolean,
) -> jint {
    let Ok(bytes) = env.convert_byte_array(&data) else {
        return INVALID;
    };
    let length = usize::try_from(length).unwrap_or(0).min(bytes.len());
    if handle == 0 || length == 0 {
        return INVALID;
    }
    // SAFETY: the handle comes from `nativeNew` and is released only by
    // `nativeFree`; `bytes` is readable for `length` bytes.
    unsafe {
        opv2_sender_send_frame(
            handle as *mut c_void,
            bytes.as_ptr(),
            length,
            pts_us as u32,
            u8::from(keyframe != 0),
        )
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSendAudio(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    data: JByteArray<'_>,
    length: jint,
    pts_us: jlong,
    sample_rate: jint,
    channels: jint,
    frame_duration_us: jint,
) -> jint {
    let Ok(bytes) = env.convert_byte_array(&data) else {
        return INVALID;
    };
    let length = usize::try_from(length).unwrap_or(0).min(bytes.len());
    let (Ok(rate), Ok(channels), Ok(duration)) = (
        u32::try_from(sample_rate),
        u8::try_from(channels),
        u32::try_from(frame_duration_us),
    ) else {
        return INVALID;
    };
    if handle == 0 || length == 0 {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe {
        opv2_sender_send_audio(
            handle as *mut c_void,
            bytes.as_ptr(),
            length,
            u64::try_from(pts_us).unwrap_or(0),
            rate,
            channels,
            duration,
        )
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeNack(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    frame_id: jint,
    group_id: jint,
    indices: JByteArray<'_>,
) -> jint {
    let Ok(indices) = env.convert_byte_array(&indices) else {
        return INVALID;
    };
    if handle == 0 || indices.is_empty() {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe {
        opv2_sender_nack(
            handle as *mut c_void,
            frame_id as u32,
            group_id as u16,
            indices.as_ptr(),
            indices.len(),
        )
    }
}

/// Applies a receiver report. `out` receives four ints: target bitrate (bps),
/// FEC parity shards, `changed | reason << 8`, and resolution percent.
#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeFeedback(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    received: jint,
    lost: jint,
    nacks: jint,
    fec_recovered: jint,
    rtt_ms: jint,
    gap_p95_ms: jint,
    decode_queue: jint,
    playout_queue: jint,
    delay_gradient_us: jint,
    out: JIntArray<'_>,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    let mut decision = Opv2Decision::default();
    // SAFETY: see `nativeSendFrame`; `decision` is writable storage.
    let status = unsafe {
        opv2_sender_feedback_ext(
            handle as *mut c_void,
            received as u32,
            lost as u32,
            nacks as u32,
            fec_recovered as u32,
            rtt_ms as u32,
            gap_p95_ms as u32,
            decode_queue as u16,
            playout_queue as u16,
            delay_gradient_us,
            &raw mut decision,
        )
    };
    if status == 0 {
        let packed = [
            decision.target_bitrate_bps as jint,
            jint::from(decision.fec_parity_shards),
            jint::from(decision.changed) | (jint::from(decision.reason) << 8),
            jint::from(decision.resolution_percent),
        ];
        if env.set_int_array_region(&out, 0, &packed).is_err() {
            return INVALID;
        }
    }
    status
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSetDelayGradient(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    enabled: jboolean,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe { opv2_sender_set_delay_gradient(handle as *mut c_void, u8::from(enabled != 0)) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSetBitrate(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    bitrate_bps: jint,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe { opv2_sender_set_bitrate(handle as *mut c_void, bitrate_bps as u32) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSetMaxBitrate(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    max_bitrate_bps: jint,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe { opv2_sender_set_max_bitrate(handle as *mut c_void, max_bitrate_bps as u32) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeSetAudioRedundancy(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    frames: jint,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    let Ok(frames) = u8::try_from(frames) else {
        return INVALID;
    };
    // SAFETY: see `nativeSendFrame`.
    unsafe { opv2_sender_set_audio_redundancy(handle as *mut c_void, frames) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeLocalPort(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    if handle == 0 {
        return 0;
    }
    // SAFETY: see `nativeSendFrame`.
    jint::from(unsafe { opv2_sender_local_port(handle as *mut c_void) })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativePollInput(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut buf = [0u8; crate::MAX_DATAGRAM_SIZE];
    // SAFETY: `handle` is live and `buf` is writable for `buf.len()` bytes.
    let len = unsafe { opv2_sender_poll_input(handle as *mut c_void, buf.as_mut_ptr(), buf.len()) };
    if len <= 0 {
        return std::ptr::null_mut();
    }
    let Ok(len) = usize::try_from(len) else {
        return std::ptr::null_mut();
    };
    match env.byte_array_from_slice(buf.get(..len).unwrap_or_default()) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeInputAck(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    highest_seq: jint,
) -> jint {
    if handle == 0 {
        return INVALID;
    }
    // SAFETY: see `nativeSendFrame`.
    unsafe { opv2_sender_input_ack(handle as *mut c_void, highest_seq as u32) }
}

/// Fills `out` with: frames sent, packets sent, bytes sent, dropped frames,
/// dropped packets, retransmits, send errors.
#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeStats(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    out: JLongArray<'_>,
) {
    if handle == 0 {
        return;
    }
    let mut stats = Opv2SenderStats::default();
    // SAFETY: see `nativeSendFrame`; `stats` is writable storage.
    unsafe { opv2_sender_get_stats(handle as *mut c_void, &raw mut stats) };
    let packed = [
        stats.frames_sent as jlong,
        stats.packets_sent as jlong,
        stats.bytes_sent as jlong,
        stats.dropped_frames as jlong,
        stats.dropped_packets as jlong,
        stats.retransmits as jlong,
        stats.send_errors as jlong,
    ];
    if env.set_long_array_region(&out, 0, &packed).is_err() {
        // The caller treats an untouched array as "no stats yet".
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Sender_nativeFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: the handle came from `nativeNew` and Kotlin frees it once.
        unsafe { opv2_sender_free(handle as *mut c_void) };
    }
}
