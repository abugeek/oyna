//! JNI bridge for the shared capability- and measurement-driven stream policy.
//!
//! Kotlin owns one handle per session and calls every method from the stream
//! coordinator thread. The adapter is a thin conversion layer over the C ABI in
//! `policy_ffi`; no decision logic lives here.
#![expect(
    unsafe_code,
    unreachable_pub,
    reason = "this module implements the platform FFI boundary"
)]

use jni::JNIEnv;
use jni::objects::JObject;
use jni::sys::{jboolean, jint, jlong, jlongArray};

use crate::policy_ffi::{
    OpPolicyCapabilities, OpPolicyCapability, OpPolicyDecision, OpPolicyMeasurements, OpPolicyMode,
    op_policy_free, op_policy_mode, op_policy_new, op_policy_new_at, op_policy_set_intent,
    op_policy_update,
};

const DECISION_FIELDS: usize = 8;
const MODE_FIELDS: usize = 6;

fn bool_byte(value: jboolean) -> u8 {
    u8::from(value != 0)
}

fn clamp_u16(value: jint) -> u16 {
    u16::try_from(value.clamp(0, i32::from(u16::MAX))).unwrap_or(0)
}

fn clamp_u32(value: jint) -> u32 {
    u32::try_from(value.max(0)).unwrap_or(0)
}

fn capability(available: jboolean, width: jint, height: jint, fps: jint) -> OpPolicyCapability {
    OpPolicyCapability {
        available: bool_byte(available),
        hardware: bool_byte(available),
        max_width: clamp_u16(width),
        max_height: clamp_u16(height),
        max_fps: clamp_u16(fps),
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn capabilities(
    display_hz: jint,
    h264_available: jboolean,
    h264_width: jint,
    h264_height: jint,
    h264_fps: jint,
    hevc_available: jboolean,
    hevc_width: jint,
    hevc_height: jint,
    hevc_fps: jint,
) -> OpPolicyCapabilities {
    OpPolicyCapabilities {
        display_hz: clamp_u16(display_hz),
        h264: capability(h264_available, h264_width, h264_height, h264_fps),
        hevc: capability(hevc_available, hevc_width, hevc_height, hevc_fps),
    }
}

fn mode(
    width: jint,
    height: jint,
    fps: jint,
    codec: jint,
    cq: jint,
    bitrate: jint,
) -> OpPolicyMode {
    OpPolicyMode {
        width: clamp_u16(width),
        height: clamp_u16(height),
        fps: clamp_u16(fps),
        codec: u8::try_from(codec.clamp(0, 2)).unwrap_or(1),
        cq: u8::try_from(cq.clamp(0, i32::from(u8::MAX))).unwrap_or(72),
        bitrate_cap_bps: clamp_u32(bitrate),
    }
}

fn mode_values(value: OpPolicyMode) -> [i64; MODE_FIELDS] {
    [
        i64::from(value.width),
        i64::from(value.height),
        i64::from(value.fps),
        i64::from(value.codec),
        i64::from(value.cq),
        i64::from(value.bitrate_cap_bps),
    ]
}

fn decision_values(value: OpPolicyDecision) -> [i64; DECISION_FIELDS] {
    [
        i64::from(value.mode.width),
        i64::from(value.mode.height),
        i64::from(value.mode.fps),
        i64::from(value.mode.codec),
        i64::from(value.mode.cq),
        i64::from(value.mode.bitrate_cap_bps),
        i64::from(value.changed),
        i64::from(value.reason),
    ]
}

fn long_array(env: &JNIEnv<'_>, values: &[i64]) -> jlongArray {
    let Ok(length) = i32::try_from(values.len()) else {
        return std::ptr::null_mut();
    };
    let Ok(array) = env.new_long_array(length) else {
        return std::ptr::null_mut();
    };
    if env.set_long_array_region(&array, 0, values).is_err() {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeNew(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    display_hz: jint,
    h264_available: jboolean,
    h264_width: jint,
    h264_height: jint,
    h264_fps: jint,
    hevc_available: jboolean,
    hevc_width: jint,
    hevc_height: jint,
    hevc_fps: jint,
    intent: jint,
) -> jlong {
    let capabilities = capabilities(
        display_hz,
        h264_available,
        h264_width,
        h264_height,
        h264_fps,
        hevc_available,
        hevc_width,
        hevc_height,
        hevc_fps,
    );
    let mut status = -1;
    // SAFETY: `status` is a writable stack slot for the duration of the call.
    let handle = unsafe {
        op_policy_new(
            capabilities,
            u8::try_from(intent.clamp(0, 3)).unwrap_or(1),
            &raw mut status,
        )
    };
    if status != 0 {
        return 0;
    }
    handle as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeNewAt(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    display_hz: jint,
    h264_available: jboolean,
    h264_width: jint,
    h264_height: jint,
    h264_fps: jint,
    hevc_available: jboolean,
    hevc_width: jint,
    hevc_height: jint,
    hevc_fps: jint,
    intent: jint,
    mode_width: jint,
    mode_height: jint,
    mode_fps: jint,
    mode_codec: jint,
    mode_cq: jint,
    mode_bitrate: jint,
    now_ms: jlong,
) -> jlong {
    let capabilities = capabilities(
        display_hz,
        h264_available,
        h264_width,
        h264_height,
        h264_fps,
        hevc_available,
        hevc_width,
        hevc_height,
        hevc_fps,
    );
    let mut status = -1;
    // SAFETY: `status` is a writable stack slot for the duration of the call.
    let handle = unsafe {
        op_policy_new_at(
            capabilities,
            u8::try_from(intent.clamp(0, 3)).unwrap_or(1),
            mode(
                mode_width,
                mode_height,
                mode_fps,
                mode_codec,
                mode_cq,
                mode_bitrate,
            ),
            u64::try_from(now_ms.max(0)).unwrap_or(0),
            &raw mut status,
        )
    };
    if status != 0 {
        return 0;
    }
    handle as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeUpdate(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    decode_p50_ms: jint,
    decode_p95_ms: jint,
    arrived_fps: jint,
    presented_fps: jint,
    dropped_frames: jint,
    late_frames: jint,
    decode_queue: jint,
    rtt_ms: jint,
    loss_ppm: jint,
    nack_ppm: jint,
    arrival_gap_p95_ms: jint,
    thermal: jint,
    low_power: jboolean,
    now_ms: jlong,
) -> jlongArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let measurements = OpPolicyMeasurements {
        decode_p50_ms: clamp_u32(decode_p50_ms),
        decode_p95_ms: clamp_u32(decode_p95_ms),
        arrived_fps: clamp_u16(arrived_fps),
        presented_fps: clamp_u16(presented_fps),
        dropped_frames: clamp_u32(dropped_frames),
        late_frames: clamp_u32(late_frames),
        decode_queue: clamp_u16(decode_queue),
        rtt_ms: clamp_u32(rtt_ms),
        loss_ppm: clamp_u32(loss_ppm),
        nack_ppm: clamp_u32(nack_ppm),
        arrival_gap_p95_ms: clamp_u32(arrival_gap_p95_ms),
        thermal: u8::try_from(thermal.clamp(0, 3)).unwrap_or(0),
        low_power: bool_byte(low_power),
    };
    let mut decision = OpPolicyDecision::default();
    // SAFETY: The Kotlin owner guarantees a live handle and a writable output.
    let status = unsafe {
        op_policy_update(
            handle as *mut std::ffi::c_void,
            measurements,
            u64::try_from(now_ms.max(0)).unwrap_or(0),
            &raw mut decision,
        )
    };
    if status != 0 {
        return std::ptr::null_mut();
    }
    long_array(&env, &decision_values(decision))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeMode(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jlongArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: The Kotlin owner guarantees a live handle.
    let mode = unsafe { op_policy_mode(handle as *const std::ffi::c_void) };
    long_array(&env, &mode_values(mode))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeSetIntent(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    intent: jint,
) -> jlongArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut decision = OpPolicyDecision::default();
    // SAFETY: The Kotlin owner guarantees a live handle and output slot.
    let status = unsafe {
        op_policy_set_intent(
            handle as *mut std::ffi::c_void,
            u8::try_from(intent.clamp(0, 3)).unwrap_or(1),
            &raw mut decision,
        )
    };
    if status != 0 {
        return std::ptr::null_mut();
    }
    long_array(&env, &decision_values(decision))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_orchardpane_mobile_StreamPolicy_nativeFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: The Kotlin owner frees each live handle exactly once.
        unsafe { op_policy_free(handle as *mut std::ffi::c_void) };
    }
}
