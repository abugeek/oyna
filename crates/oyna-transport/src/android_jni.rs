//! JNI bridge for the shared Rust OYN2 FEC/reordering receiver.
//!
//! The Android client owns one handle per connection and calls every method
//! from a single UDP coroutine, matching the iOS adapter's confinement rules.
#![expect(
    unsafe_code,
    unreachable_pub,
    reason = "this module implements the platform FFI boundary"
)]

use std::ffi::c_void;
use std::slice;

use jni::JNIEnv;
use jni::objects::{JByteArray, JObject, ReleaseMode};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jlongArray};

use crate::receiver_ffi::{
    Opv2AudioStats, Opv2ReceivedAudio, Opv2ReceivedFrame, opv2_receiver_audio_stats,
    opv2_receiver_control, opv2_receiver_free, opv2_receiver_ingest, opv2_receiver_new,
    opv2_receiver_new_authenticated, opv2_receiver_new_authenticated_session, opv2_receiver_poll,
    opv2_receiver_pop, opv2_receiver_pop_audio, opv2_receiver_ready_flags,
    opv2_receiver_repair_rtt_us, opv2_receiver_report, opv2_receiver_seal_nack,
    opv2_receiver_set_frame_interval_us,
};

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeNew(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    session_id: jint,
) -> jlong {
    opv2_receiver_new(session_id.cast_unsigned()) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeNewAuthenticated(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    session_id: jint,
    token: JByteArray<'_>,
) -> jlong {
    let Ok(bytes) = env.convert_byte_array(token) else {
        return 0;
    };
    if bytes.len() != 32 {
        return 0;
    }
    // SAFETY: `bytes` is alive for the duration of the call and the length was
    // checked to be exactly one pairing token.
    unsafe {
        opv2_receiver_new_authenticated(session_id.cast_unsigned(), bytes.as_ptr(), bytes.len())
            as jlong
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeNewAuthenticatedSession(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    session_id: jint,
    token: JByteArray<'_>,
    nonce: JByteArray<'_>,
) -> jlong {
    let (Ok(token), Ok(nonce)) = (env.convert_byte_array(token), env.convert_byte_array(nonce))
    else {
        return 0;
    };
    if token.len() != 32 || nonce.len() != 16 {
        return 0;
    }
    // SAFETY: `token` and `nonce` are alive for the call and their lengths were checked.
    unsafe {
        opv2_receiver_new_authenticated_session(
            session_id.cast_unsigned(),
            token.as_ptr(),
            token.len(),
            nonce.as_ptr(),
            nonce.len(),
        ) as jlong
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeIngest(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    data: JByteArray<'_>,
    length: jint,
) -> jint {
    if handle == 0 || length <= 0 {
        return -1;
    }
    let Ok(length) = usize::try_from(length) else {
        return -1;
    };
    if length > crate::MAX_DATAGRAM_SIZE {
        return -1;
    }
    // SAFETY: The Kotlin caller passes a live handle and a readable array. The
    // JNI array elements are pinned/copied by the VM only for this call; the
    // receiver copies the bytes it needs before returning.
    let Ok(elements) = (unsafe { env.get_array_elements(&data, ReleaseMode::NoCopyBack) }) else {
        return -1;
    };
    if length > elements.len() {
        return -1;
    }
    // SAFETY: `elements` is the pinned JNI array for `length` readable bytes and
    // the receiver copies what it needs before returning.
    let status = unsafe {
        opv2_receiver_ingest(
            handle as *mut c_void,
            elements.as_ptr().cast::<u8>(),
            length,
        )
    };
    if status < 0 {
        return status;
    }
    // SAFETY: `handle` is live and exclusively accessed on the UDP coroutine.
    unsafe { opv2_receiver_ready_flags(handle as *mut c_void) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativePop(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut frame = Opv2ReceivedFrame::default();
    // SAFETY: The Kotlin owner guarantees one live handle and the output
    // struct points to native storage that is copied before the next pop.
    let status = unsafe { opv2_receiver_pop(handle as *mut c_void, &raw mut frame) };
    if status != 1 || frame.data.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: The receiver returned a readable slice of `frame.len` bytes.
    let data = unsafe { slice::from_raw_parts(frame.data, frame.len) };
    let Ok(total_len) = jni::sys::jsize::try_from(12usize.saturating_add(data.len())) else {
        return std::ptr::null_mut();
    };
    let Ok(array) = env.new_byte_array(total_len) else {
        return std::ptr::null_mut();
    };
    let mut header = [0u8; 12];
    header[0..8].copy_from_slice(&u64::from(frame.pts_us).to_be_bytes());
    header[8] = frame.keyframe;
    // SAFETY: `header` and `data` are valid byte slices; reinterpreting `[u8]` as `[i8]`
    // (`jbyte`) has identical size, alignment, and valid bit patterns.
    let header_i8 = unsafe { slice::from_raw_parts(header.as_ptr().cast::<i8>(), header.len()) };
    let data_i8 = unsafe { slice::from_raw_parts(data.as_ptr().cast::<i8>(), data.len()) };
    if env.set_byte_array_region(&array, 0, header_i8).is_err()
        || env.set_byte_array_region(&array, 12, data_i8).is_err()
    {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

/// Next audio frame in sequence order as
/// `[u64 pts][u32 sequence][u32 lost_before][u32 sample_rate][u8 channels]
/// [u8 encoding][2 reserved][Opus packet]`, or null.
#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativePopAudio(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut audio = Opv2ReceivedAudio::default();
    // SAFETY: The Kotlin owner guarantees one live handle; the frame storage
    // is copied before the next pop.
    let status = unsafe { opv2_receiver_pop_audio(handle as *mut c_void, &raw mut audio) };
    if status != 1 || audio.data.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: The receiver returned a readable slice of `audio.len` bytes.
    let data = unsafe { slice::from_raw_parts(audio.data, audio.len) };
    let Ok(total_len) = jni::sys::jsize::try_from(24usize.saturating_add(data.len())) else {
        return std::ptr::null_mut();
    };
    let Ok(array) = env.new_byte_array(total_len) else {
        return std::ptr::null_mut();
    };
    let mut header = [0u8; 24];
    header[0..8].copy_from_slice(&audio.pts_us.to_be_bytes());
    header[8..12].copy_from_slice(&audio.sequence.to_be_bytes());
    header[12..16].copy_from_slice(&audio.lost_before.to_be_bytes());
    header[16..20].copy_from_slice(&audio.sample_rate.to_be_bytes());
    header[20] = audio.channels;
    header[21] = audio.encoding;
    // SAFETY: `[u8]` and `[i8]` (`jbyte`) have identical layout.
    let header_i8 = unsafe { slice::from_raw_parts(header.as_ptr().cast::<i8>(), header.len()) };
    let data_i8 = unsafe { slice::from_raw_parts(data.as_ptr().cast::<i8>(), data.len()) };
    if env.set_byte_array_region(&array, 0, header_i8).is_err()
        || env.set_byte_array_region(&array, 24, data_i8).is_err()
    {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

/// Audio counters: received, duplicates, late, recovered, lost, nacks, malformed.
#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeAudioStats(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jlongArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut stats = Opv2AudioStats::default();
    // SAFETY: The Kotlin owner guarantees one live handle.
    if unsafe { opv2_receiver_audio_stats(handle as *mut c_void, &raw mut stats) } != 0 {
        return std::ptr::null_mut();
    }
    let values = [
        stats.received,
        stats.duplicates,
        stats.late,
        stats.recovered,
        stats.lost,
        stats.nacks,
        stats.malformed,
    ]
    .map(|value| i64::try_from(value).unwrap_or(i64::MAX));
    let Ok(array) = env.new_long_array(7) else {
        return std::ptr::null_mut();
    };
    if env.set_long_array_region(&array, 0, &values).is_err() {
        return std::ptr::null_mut();
    }
    array.into_raw()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativePoll(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jboolean {
    if handle == 0 {
        return 0;
    }
    // SAFETY: The Kotlin owner guarantees one live handle.
    u8::from(unsafe { opv2_receiver_poll(handle as *mut c_void) } != 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeControl(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut pointer: *const u8 = std::ptr::null();
    let mut length = 0usize;
    // SAFETY: The Kotlin owner guarantees one live handle and writable output
    // pointer/length variables.
    let status =
        unsafe { opv2_receiver_control(handle as *mut c_void, &raw mut pointer, &raw mut length) };
    if status != 1 || pointer.is_null() || length == 0 {
        return std::ptr::null_mut();
    }
    // SAFETY: The control buffer is valid until the next control call; copy it
    // into the JVM before returning.
    let data = unsafe { slice::from_raw_parts(pointer, length) };
    match env.byte_array_from_slice(data) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeRepairRttUs(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    if handle == 0 {
        return 0;
    }
    // SAFETY: The Kotlin owner guarantees one live handle.
    let rtt = unsafe { opv2_receiver_repair_rtt_us(handle as *mut c_void) };
    jint::try_from(rtt).unwrap_or(jint::MAX)
}

/// Returns the sealed UDP datagram for one encoded NACK, or null when the
/// NACK must be sent over TCP.
#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeSealNack(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    control: JByteArray<'_>,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let Ok(bytes) = env.convert_byte_array(control) else {
        return std::ptr::null_mut();
    };
    let mut sealed = [0u8; crate::MAX_DATAGRAM_SIZE];
    // SAFETY: The Kotlin owner guarantees one live handle; both buffers are
    // alive for the duration of the call.
    let length = unsafe {
        opv2_receiver_seal_nack(
            handle as *mut c_void,
            bytes.as_ptr(),
            bytes.len(),
            sealed.as_mut_ptr(),
            sealed.len(),
        )
    };
    let Ok(length) = usize::try_from(length) else {
        return std::ptr::null_mut();
    };
    if length == 0 {
        return std::ptr::null_mut();
    }
    match env.byte_array_from_slice(sealed.get(..length).unwrap_or_default()) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeReport(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    rtt_ms: jint,
    frame_interval_ms: jint,
) -> jbyteArray {
    if handle == 0 {
        return std::ptr::null_mut();
    }
    let mut report = [0u8; crate::control::EXTENDED_FEEDBACK_SIZE];
    // SAFETY: The Kotlin owner guarantees one live handle and the output array
    // has the 32 bytes required by the extended feedback C adapter.
    let status = unsafe {
        opv2_receiver_report(
            handle as *mut c_void,
            report.as_mut_ptr(),
            rtt_ms.max(0).cast_unsigned(),
            frame_interval_ms.max(0).cast_unsigned(),
        )
    };
    if status != 0 {
        return std::ptr::null_mut();
    }
    match env.byte_array_from_slice(&report) {
        Ok(array) => array.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeSetFrameIntervalUs(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    interval_us: jint,
) {
    if handle == 0 || interval_us < 0 {
        return;
    }
    // SAFETY: The Kotlin owner guarantees one live handle.
    unsafe {
        opv2_receiver_set_frame_interval_us(handle as *mut c_void, interval_us.cast_unsigned());
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_Oyn2Receiver_nativeFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: The Kotlin AutoCloseable transfers the handle exactly once.
        unsafe { opv2_receiver_free(handle as *mut c_void) };
    }
}
