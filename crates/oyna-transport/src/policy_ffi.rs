//! C adapter for the capability- and measurement-driven stream policy.
//!
//! The policy owns no platform state. Swift supplies runtime capabilities and
//! one-sample measurements; the adapter returns the mode the policy would
//! choose. Handles are confined to the caller's stream actor.
#![expect(
    unsafe_code,
    clippy::missing_safety_doc,
    reason = "this module implements the platform FFI boundary"
)]

use std::ffi::c_void;
use std::ptr;

use oyna_policy::{
    Capabilities, Codec, CodecCapability, Decision, Intent, Measurements, Mode, Policy, Reason,
    Thermal,
};

/// One decoder's advertised limits. `available` is zero when the platform has
/// no hardware decoder for this codec.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OpPolicyCapability {
    /// Non-zero when the platform offers this codec.
    pub available: u8,
    /// Non-zero when the offered decoder is hardware accelerated.
    pub hardware: u8,
    /// Maximum coded width.
    pub max_width: u16,
    /// Maximum coded height.
    pub max_height: u16,
    /// Maximum frame rate.
    pub max_fps: u16,
}

/// Runtime capabilities supplied by the platform adapter.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OpPolicyCapabilities {
    /// Active display refresh rate.
    pub display_hz: u16,
    /// H.264 decoder limits.
    pub h264: OpPolicyCapability,
    /// HEVC decoder limits.
    pub hevc: OpPolicyCapability,
}

/// One sample interval of measurements. Counters are deltas since the previous
/// call.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OpPolicyMeasurements {
    /// Decode time p50 in milliseconds.
    pub decode_p50_ms: u32,
    /// Decode time p95 in milliseconds.
    pub decode_p95_ms: u32,
    /// Frames that arrived in the interval.
    pub arrived_fps: u16,
    /// Frames presented in the interval.
    pub presented_fps: u16,
    /// Decoder input frames dropped in the interval.
    pub dropped_frames: u32,
    /// Frames released after their target presentation time.
    pub late_frames: u32,
    /// Frames currently queued for the decoder.
    pub decode_queue: u16,
    /// Control-channel round-trip time in milliseconds.
    pub rtt_ms: u32,
    /// Pre-repair media loss in parts per million.
    pub loss_ppm: u32,
    /// NACK requests in parts per million.
    pub nack_ppm: u32,
    /// p95 media-packet arrival gap in milliseconds.
    pub arrival_gap_p95_ms: u32,
    /// 0 nominal, 1 fair, 2 serious, 3 critical.
    pub thermal: u8,
    /// Non-zero when the platform is in low-power mode.
    pub low_power: u8,
}

/// One concrete operating point.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OpPolicyMode {
    /// Coded width in pixels.
    pub width: u16,
    /// Coded height in pixels.
    pub height: u16,
    /// Coded frame rate.
    pub fps: u16,
    /// 1 = H.264, 2 = HEVC.
    pub codec: u8,
    /// Constant-quality target passed in hello.
    pub cq: u8,
    /// Bitrate ceiling in bits per second.
    pub bitrate_cap_bps: u32,
}

/// The policy's answer for one update.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OpPolicyDecision {
    /// The mode the policy would apply.
    pub mode: OpPolicyMode,
    /// Non-zero when the mode differs from the previous decision.
    pub changed: u8,
    /// 0 hold, 1 decode, 2 thermal, 3 low power, 4 network, 5 recover,
    /// 6 intent, 7 capabilities.
    pub reason: u8,
}

/// Creates a policy. Returns null when no mode is supported or the intent is
/// invalid. `status` is zero on success and negative on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_new(
    capabilities: OpPolicyCapabilities,
    intent: u8,
    status: *mut i32,
) -> *mut c_void {
    let mut result = -1;
    let handle = if let Some(intent) = intent_from_u8(intent) {
        match Policy::new(capabilities_from_c(capabilities), intent) {
            Ok(policy) => {
                result = 0;
                Box::into_raw(Box::new(policy)).cast::<c_void>()
            }
            Err(_) => ptr::null_mut(),
        }
    } else {
        ptr::null_mut()
    };
    // SAFETY: `status` is either null or a writable caller-owned i32.
    if let Some(status) = unsafe { status.as_mut() } {
        *status = result;
    }
    handle
}

/// Creates a policy resumed at a specific mode. Returns null when the mode is
/// not supported or the intent is invalid. `status` is zero on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_new_at(
    capabilities: OpPolicyCapabilities,
    intent: u8,
    mode: OpPolicyMode,
    now_ms: u64,
    status: *mut i32,
) -> *mut c_void {
    let mut result = -1;
    let handle = if let Some(intent) = intent_from_u8(intent) {
        match Policy::resume_at(
            capabilities_from_c(capabilities),
            intent,
            mode_from_c(mode),
            now_ms,
        ) {
            Ok(policy) => {
                result = 0;
                Box::into_raw(Box::new(policy)).cast::<c_void>()
            }
            Err(_) => ptr::null_mut(),
        }
    } else {
        ptr::null_mut()
    };
    // SAFETY: `status` is either null or a writable caller-owned i32.
    if let Some(status) = unsafe { status.as_mut() } {
        *status = result;
    }
    handle
}

/// Releases a policy handle. Null is ignored.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_free(handle: *mut c_void) {
    if !handle.is_null() {
        // SAFETY: A non-null handle came from `op_policy_new` and is freed once.
        unsafe { drop(Box::from_raw(handle.cast::<Policy>())) };
    }
}

/// Returns the current mode. A null handle returns a zeroed mode.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_mode(handle: *const c_void) -> OpPolicyMode {
    // SAFETY: A non-null handle is a live policy created by `op_policy_new`.
    let Some(policy) = (unsafe { handle.cast::<Policy>().as_ref() }) else {
        return OpPolicyMode::default();
    };
    mode_to_c(policy.mode())
}

/// Evaluates one sample interval. Returns zero on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_update(
    handle: *mut c_void,
    measurements: OpPolicyMeasurements,
    now_ms: u64,
    out: *mut OpPolicyDecision,
) -> i32 {
    // SAFETY: A non-null handle is a live policy created by `op_policy_new`.
    let policy = unsafe { handle.cast::<Policy>().as_mut() };
    // SAFETY: `out` is either null or a caller-owned decision slot.
    let out = unsafe { out.as_mut() };
    let (Some(policy), Some(out)) = (policy, out) else {
        return -1;
    };
    let decision = policy.update(&measurements_from_c(measurements), now_ms);
    *out = decision_to_c(decision);
    0
}

/// Changes intent and returns the new decision. Returns zero on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_set_intent(
    handle: *mut c_void,
    intent: u8,
    out: *mut OpPolicyDecision,
) -> i32 {
    // SAFETY: A non-null handle is a live policy created by `op_policy_new`.
    let policy = unsafe { handle.cast::<Policy>().as_mut() };
    // SAFETY: `out` is either null or a caller-owned decision slot.
    let out = unsafe { out.as_mut() };
    let (Some(policy), Some(intent), Some(out)) = (policy, intent_from_u8(intent), out) else {
        return -1;
    };
    match policy.set_intent(intent) {
        Ok(decision) => {
            *out = decision_to_c(decision);
            0
        }
        Err(_) => -1,
    }
}

/// Changes capabilities and returns the new decision. Returns zero on success.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn op_policy_set_capabilities(
    handle: *mut c_void,
    capabilities: OpPolicyCapabilities,
    out: *mut OpPolicyDecision,
) -> i32 {
    // SAFETY: A non-null handle is a live policy created by `op_policy_new`.
    let policy = unsafe { handle.cast::<Policy>().as_mut() };
    // SAFETY: `out` is either null or a caller-owned decision slot.
    let out = unsafe { out.as_mut() };
    let (Some(policy), Some(out)) = (policy, out) else {
        return -1;
    };
    match policy.set_capabilities(capabilities_from_c(capabilities)) {
        Ok(decision) => {
            *out = decision_to_c(decision);
            0
        }
        Err(_) => -1,
    }
}

fn capabilities_from_c(capabilities: OpPolicyCapabilities) -> Capabilities {
    Capabilities {
        display_hz: capabilities.display_hz,
        h264: codec_capability(capabilities.h264),
        hevc: codec_capability(capabilities.hevc),
    }
}

fn codec_capability(capability: OpPolicyCapability) -> Option<CodecCapability> {
    if capability.available == 0 || capability.hardware == 0 {
        return None;
    }
    Some(CodecCapability {
        hardware: true,
        max_width: capability.max_width,
        max_height: capability.max_height,
        max_fps: capability.max_fps,
    })
}

fn measurements_from_c(measurements: OpPolicyMeasurements) -> Measurements {
    Measurements {
        decode_p50_ms: measurements.decode_p50_ms,
        decode_p95_ms: measurements.decode_p95_ms,
        arrived_fps: measurements.arrived_fps,
        presented_fps: measurements.presented_fps,
        dropped_frames: measurements.dropped_frames,
        late_frames: measurements.late_frames,
        decode_queue: measurements.decode_queue,
        rtt_ms: measurements.rtt_ms,
        loss_ppm: measurements.loss_ppm,
        nack_ppm: measurements.nack_ppm,
        arrival_gap_p95_ms: measurements.arrival_gap_p95_ms,
        thermal: thermal_from_u8(measurements.thermal),
        low_power: measurements.low_power != 0,
    }
}

fn mode_from_c(mode: OpPolicyMode) -> Mode {
    Mode {
        width: mode.width,
        height: mode.height,
        fps: mode.fps,
        codec: if mode.codec == 2 {
            Codec::Hevc
        } else {
            Codec::H264
        },
        cq: mode.cq,
        bitrate_cap_bps: mode.bitrate_cap_bps,
    }
}

fn mode_to_c(mode: Mode) -> OpPolicyMode {
    OpPolicyMode {
        width: mode.width,
        height: mode.height,
        fps: mode.fps,
        codec: match mode.codec {
            Codec::H264 => 1,
            Codec::Hevc => 2,
        },
        cq: mode.cq,
        bitrate_cap_bps: mode.bitrate_cap_bps,
    }
}

fn decision_to_c(decision: Decision) -> OpPolicyDecision {
    OpPolicyDecision {
        mode: mode_to_c(decision.mode),
        changed: u8::from(decision.changed),
        reason: match decision.reason {
            Reason::Hold => 0,
            Reason::DecodePressure => 1,
            Reason::Thermal => 2,
            Reason::LowPower => 3,
            Reason::NetworkStress => 4,
            Reason::Recover => 5,
            Reason::IntentChanged => 6,
            Reason::CapabilitiesChanged => 7,
        },
    }
}

const fn intent_from_u8(intent: u8) -> Option<Intent> {
    match intent {
        0 => Some(Intent::Saver),
        1 => Some(Intent::Balanced),
        2 => Some(Intent::Quality),
        3 => Some(Intent::Latency),
        _ => None,
    }
}

const fn thermal_from_u8(thermal: u8) -> Thermal {
    match thermal {
        1 => Thermal::Fair,
        2 => Thermal::Serious,
        3 => Thermal::Critical,
        _ => Thermal::Nominal,
    }
}
