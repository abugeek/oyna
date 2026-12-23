//! Native Android AAudio low-latency callback output bridged via JNI.
//!
//! Dynamically loads `libaaudio.so` (Android API 26+) so this module adds zero
//! build-time linker or crate dependencies while running a real-time
//! `AAudioStream_dataCallback` fed by a lock-free SPSC PCM ring buffer.

#![expect(
    unsafe_code,
    unreachable_pub,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::indexing_slicing,
    reason = "this module implements the Android AAudio C/JNI FFI boundary"
)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use jni::JNIEnv;
use jni::objects::{JByteArray, JIntArray, JLongArray, JObject, ReleaseMode};
use jni::sys::{jboolean, jint, jlong};

const AAUDIO_OK: i32 = 0;
const AAUDIO_DIRECTION_OUTPUT: i32 = 0;
const AAUDIO_FORMAT_PCM_I16: i32 = 1;
const AAUDIO_SHARING_MODE_EXCLUSIVE: i32 = 0;
const AAUDIO_SHARING_MODE_SHARED: i32 = 1;
const AAUDIO_PERFORMANCE_MODE_LOW_LATENCY: i32 = 12;
const AAUDIO_USAGE_GAME: i32 = 14;
const AAUDIO_CONTENT_TYPE_MUSIC: i32 = 2;
const AAUDIO_CALLBACK_RESULT_CONTINUE: i32 = 0;
const CLOCK_MONOTONIC: i32 = 1;
const RTLD_NOW: c_int = 2;

/// 16,384 stereo i16 frames (~341 ms at 48 kHz), power of two for bitmasking.
const RING_FRAMES: usize = 16_384;
const RING_MASK: u64 = (RING_FRAMES - 1) as u64;
/// Default ring prefill when the caller does not specify a link-tuned cushion.
const DEFAULT_PREFILL_MS: usize = 18;
/// Bounds on caller-supplied link-adaptive prefill (8 ms clean 5 GHz / LAN up
/// to 40 ms congested links).
const MIN_PREFILL_MS: usize = 4;
const MAX_PREFILL_MS: usize = 40;

#[repr(C)]
struct AAudioStreamBuilder {
    _private: [u8; 0],
}

#[repr(C)]
struct AAudioStream {
    _private: [u8; 0],
}

type DataCallback = unsafe extern "C" fn(
    stream: *mut AAudioStream,
    user_data: *mut c_void,
    audio_data: *mut c_void,
    num_frames: i32,
) -> i32;

type ErrorCallback =
    unsafe extern "C" fn(stream: *mut AAudioStream, user_data: *mut c_void, error: i32);

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

struct AAudioApi {
    create_builder: unsafe extern "C" fn(*mut *mut AAudioStreamBuilder) -> i32,
    delete_builder: unsafe extern "C" fn(*mut AAudioStreamBuilder) -> i32,
    set_direction: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_sample_rate: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_channel_count: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_format: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_sharing_mode: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_performance_mode: unsafe extern "C" fn(*mut AAudioStreamBuilder, i32),
    set_usage: Option<unsafe extern "C" fn(*mut AAudioStreamBuilder, i32)>,
    set_content_type: Option<unsafe extern "C" fn(*mut AAudioStreamBuilder, i32)>,
    set_data_callback: unsafe extern "C" fn(*mut AAudioStreamBuilder, DataCallback, *mut c_void),
    set_error_callback: unsafe extern "C" fn(*mut AAudioStreamBuilder, ErrorCallback, *mut c_void),
    open_stream: unsafe extern "C" fn(*mut AAudioStreamBuilder, *mut *mut AAudioStream) -> i32,
    request_start: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    request_stop: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    close_stream: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_frames_per_burst: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_buffer_size_in_frames: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_buffer_capacity_in_frames: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    set_buffer_size_in_frames: unsafe extern "C" fn(*mut AAudioStream, i32) -> i32,
    get_performance_mode: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_sharing_mode: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_xrun_count: unsafe extern "C" fn(*mut AAudioStream) -> i32,
    get_frames_read: unsafe extern "C" fn(*mut AAudioStream) -> i64,
    get_timestamp: unsafe extern "C" fn(*mut AAudioStream, i32, *mut i64, *mut i64) -> i32,
    is_mmap_used: Option<unsafe extern "C" fn(*mut AAudioStream) -> bool>,
}

// SAFETY: `AAudioApi` holds process-global immutable function pointers loaded
// once from `libaaudio.so`.
unsafe impl Sync for AAudioApi {}
// SAFETY: Same process-global function pointers.
unsafe impl Send for AAudioApi {}

unsafe fn load_sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
    let ptr = unsafe { dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: Caller specifies the exact C ABI signature matching `AAudio.h`.
    Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&ptr) })
}

fn aaudio_api() -> Option<&'static AAudioApi> {
    static API: OnceLock<Option<AAudioApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libaaudio.so` is an NDK system library on Android API 26+.
        let handle = unsafe { dlopen(c"libaaudio.so".as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: All symbols and signatures match NDK 28 `aaudio/AAudio.h`.
        unsafe {
            Some(AAudioApi {
                create_builder: load_sym(handle, c"AAudio_createStreamBuilder")?,
                delete_builder: load_sym(handle, c"AAudioStreamBuilder_delete")?,
                set_direction: load_sym(handle, c"AAudioStreamBuilder_setDirection")?,
                set_sample_rate: load_sym(handle, c"AAudioStreamBuilder_setSampleRate")?,
                set_channel_count: load_sym(handle, c"AAudioStreamBuilder_setChannelCount")?,
                set_format: load_sym(handle, c"AAudioStreamBuilder_setFormat")?,
                set_sharing_mode: load_sym(handle, c"AAudioStreamBuilder_setSharingMode")?,
                set_performance_mode: load_sym(handle, c"AAudioStreamBuilder_setPerformanceMode")?,
                set_usage: load_sym(handle, c"AAudioStreamBuilder_setUsage"),
                set_content_type: load_sym(handle, c"AAudioStreamBuilder_setContentType"),
                set_data_callback: load_sym(handle, c"AAudioStreamBuilder_setDataCallback")?,
                set_error_callback: load_sym(handle, c"AAudioStreamBuilder_setErrorCallback")?,
                open_stream: load_sym(handle, c"AAudioStreamBuilder_openStream")?,
                request_start: load_sym(handle, c"AAudioStream_requestStart")?,
                request_stop: load_sym(handle, c"AAudioStream_requestStop")?,
                close_stream: load_sym(handle, c"AAudioStream_close")?,
                get_frames_per_burst: load_sym(handle, c"AAudioStream_getFramesPerBurst")?,
                get_buffer_size_in_frames: load_sym(handle, c"AAudioStream_getBufferSizeInFrames")?,
                get_buffer_capacity_in_frames: load_sym(
                    handle,
                    c"AAudioStream_getBufferCapacityInFrames",
                )?,
                set_buffer_size_in_frames: load_sym(handle, c"AAudioStream_setBufferSizeInFrames")?,
                get_performance_mode: load_sym(handle, c"AAudioStream_getPerformanceMode")?,
                get_sharing_mode: load_sym(handle, c"AAudioStream_getSharingMode")?,
                get_xrun_count: load_sym(handle, c"AAudioStream_getXRunCount")?,
                get_frames_read: load_sym(handle, c"AAudioStream_getFramesRead")?,
                get_timestamp: load_sym(handle, c"AAudioStream_getTimestamp")?,
                is_mmap_used: load_sym(handle, c"AAudioStream_isMMapUsed"),
            })
        }
    })
    .as_ref()
}

struct AAudioEngine {
    api: &'static AAudioApi,
    stream: *mut AAudioStream,
    channels: usize,
    prefill_frames: usize,
    /// Interleaved i16 PCM ring buffer (`RING_FRAMES * channels` samples).
    samples: Box<[i16]>,
    write_frame: AtomicU64,
    read_frame: AtomicU64,
    /// Silence frames emitted by the callback before/between real audio so
    /// hardware timestamps map back onto logical written frame indices.
    silence_frames: AtomicU64,
    /// Times the sound ran out, not callbacks without sound: a quiet stretch is
    /// one, or it would look like thousands and grow the device buffer.
    ring_underruns: AtomicU32,
    ran_dry: AtomicBool,
    started_draining: AtomicBool,
    disconnected: AtomicBool,
}

/// Real-time AAudio callback: lock-free, allocation-free drain from the SPSC ring.
unsafe extern "C" fn data_callback(
    _stream: *mut AAudioStream,
    user_data: *mut c_void,
    audio_data: *mut c_void,
    num_frames: i32,
) -> i32 {
    if user_data.is_null() || audio_data.is_null() || num_frames <= 0 {
        return AAUDIO_CALLBACK_RESULT_CONTINUE;
    }
    // SAFETY: `user_data` points to the live `AAudioEngine` for the lifetime of
    // the stream (`AAudioStream_close` joins callbacks before `Box` is dropped).
    let engine = unsafe { &*(user_data as *const AAudioEngine) };
    let channels = engine.channels;
    let requested = num_frames as usize;
    let dst = audio_data.cast::<i16>();

    let read = engine.read_frame.load(Ordering::Relaxed);
    let write = engine.write_frame.load(Ordering::Acquire);
    let available = write.saturating_sub(read) as usize;
    let draining = if engine.started_draining.load(Ordering::Relaxed) {
        true
    } else if available >= engine.prefill_frames {
        engine.started_draining.store(true, Ordering::Relaxed);
        true
    } else {
        false
    };
    let to_copy = if draining {
        available.min(requested)
    } else {
        0
    };

    if to_copy > 0 {
        let start = (read & RING_MASK) as usize;
        let first = to_copy.min(RING_FRAMES - start);
        let second = to_copy - first;
        // SAFETY: `start + first <= RING_FRAMES` and `dst` has `requested * channels` i16s.
        unsafe {
            ptr::copy_nonoverlapping(
                engine.samples.as_ptr().add(start * channels),
                dst,
                first * channels,
            );
            if second > 0 {
                ptr::copy_nonoverlapping(
                    engine.samples.as_ptr(),
                    dst.add(first * channels),
                    second * channels,
                );
            }
        }
        engine
            .read_frame
            .store(read + to_copy as u64, Ordering::Release);
    }

    if to_copy < requested {
        let missing = requested - to_copy;
        // SAFETY: Remaining slice within `audio_data` is writable for `missing * channels` i16s.
        unsafe {
            ptr::write_bytes(dst.add(to_copy * channels), 0, missing * channels);
        }
        engine
            .silence_frames
            .fetch_add(missing as u64, Ordering::Relaxed);
        if draining && !engine.ran_dry.swap(true, Ordering::Relaxed) {
            engine.ring_underruns.fetch_add(1, Ordering::Relaxed);
        }
    } else {
        engine.ran_dry.store(false, Ordering::Relaxed);
    }
    AAUDIO_CALLBACK_RESULT_CONTINUE
}

unsafe extern "C" fn error_callback(
    _stream: *mut AAudioStream,
    user_data: *mut c_void,
    _error: i32,
) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: `user_data` points to the live `AAudioEngine`.
    let engine = unsafe { &*(user_data as *const AAudioEngine) };
    engine.disconnected.store(true, Ordering::Release);
}

fn open_stream_with_mode(
    api: &'static AAudioApi,
    sample_rate: i32,
    channels: i32,
    sharing_mode: i32,
    engine_ptr: *mut c_void,
) -> Option<*mut AAudioStream> {
    let mut builder: *mut AAudioStreamBuilder = ptr::null_mut();
    // SAFETY: Calling verified `libaaudio.so` builder functions.
    let rc = unsafe { (api.create_builder)(&raw mut builder) };
    if rc != AAUDIO_OK || builder.is_null() {
        return None;
    }
    // SAFETY: `builder` is valid until `delete_builder`.
    let stream = unsafe {
        (api.set_direction)(builder, AAUDIO_DIRECTION_OUTPUT);
        (api.set_sample_rate)(builder, sample_rate);
        (api.set_channel_count)(builder, channels);
        (api.set_format)(builder, AAUDIO_FORMAT_PCM_I16);
        (api.set_sharing_mode)(builder, sharing_mode);
        (api.set_performance_mode)(builder, AAUDIO_PERFORMANCE_MODE_LOW_LATENCY);
        if let Some(set_usage) = api.set_usage {
            set_usage(builder, AAUDIO_USAGE_GAME);
        }
        if let Some(set_content) = api.set_content_type {
            set_content(builder, AAUDIO_CONTENT_TYPE_MUSIC);
        }
        (api.set_data_callback)(builder, data_callback, engine_ptr);
        (api.set_error_callback)(builder, error_callback, engine_ptr);

        let mut stream: *mut AAudioStream = ptr::null_mut();
        let open_rc = (api.open_stream)(builder, &raw mut stream);
        (api.delete_builder)(builder);
        if open_rc == AAUDIO_OK && !stream.is_null() {
            Some(stream)
        } else {
            None
        }
    };
    stream
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeOpen(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    sample_rate: jint,
    channels: jint,
    prefill_ms: jint,
) -> jlong {
    if !(24_000..=96_000).contains(&sample_rate) || !(1..=2).contains(&channels) {
        return 0;
    }
    let Some(api) = aaudio_api() else {
        return 0;
    };
    let ch = channels as usize;
    let clamped_prefill_ms = if prefill_ms <= 0 {
        DEFAULT_PREFILL_MS
    } else {
        (prefill_ms as usize).clamp(MIN_PREFILL_MS, MAX_PREFILL_MS)
    };
    let prefill_frames = ((sample_rate as usize) * clamped_prefill_ms / 1_000).max(192);
    let mut engine = Box::new(AAudioEngine {
        api,
        stream: ptr::null_mut(),
        channels: ch,
        prefill_frames,
        samples: vec![0i16; RING_FRAMES * ch].into_boxed_slice(),
        write_frame: AtomicU64::new(0),
        read_frame: AtomicU64::new(0),
        silence_frames: AtomicU64::new(0),
        ring_underruns: AtomicU32::new(0),
        ran_dry: AtomicBool::new(false),
        started_draining: AtomicBool::new(false),
        disconnected: AtomicBool::new(false),
    });
    let engine_ptr = (&raw mut *engine).cast::<c_void>();

    // Prefer EXCLUSIVE (lowest MMAP/FastMixer latency), fall back to SHARED.
    let stream = open_stream_with_mode(
        api,
        sample_rate,
        channels,
        AAUDIO_SHARING_MODE_EXCLUSIVE,
        engine_ptr,
    )
    .or_else(|| {
        open_stream_with_mode(
            api,
            sample_rate,
            channels,
            AAUDIO_SHARING_MODE_SHARED,
            engine_ptr,
        )
    });

    let Some(stream) = stream else {
        return 0;
    };

    // Tune internal AAudio buffer to max(3 bursts, 6 ms) (e.g. 6 ms on 2 ms
    // MMAP) so hardware buffering stays ultra-low while avoiding scheduler XRuns.
    // SAFETY: `stream` was opened successfully by `AAudioStreamBuilder_openStream`.
    unsafe {
        let burst = (api.get_frames_per_burst)(stream).max(64);
        let cap = (api.get_buffer_capacity_in_frames)(stream).max(burst);
        let min_target = (sample_rate / 1_000).saturating_mul(6);
        let target = burst.saturating_mul(3).max(min_target).min(cap);
        let _ = (api.set_buffer_size_in_frames)(stream, target);
        if (api.request_start)(stream) != AAUDIO_OK {
            let _ = (api.close_stream)(stream);
            return 0;
        }
    }

    engine.stream = stream;
    Box::into_raw(engine) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeInfo(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    out_ints: JIntArray<'_>,
) {
    if handle == 0 {
        return;
    }
    // SAFETY: `handle` was returned by `nativeOpen` and is owned by caller.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    let api = engine.api;
    // SAFETY: `engine.stream` is open until `nativeClose`.
    let info: [jint; 6] = unsafe {
        [
            (api.get_performance_mode)(engine.stream),
            (api.get_sharing_mode)(engine.stream),
            (api.get_frames_per_burst)(engine.stream),
            (api.get_buffer_size_in_frames)(engine.stream),
            (api.get_buffer_capacity_in_frames)(engine.stream),
            jint::from(api.is_mmap_used.is_some_and(|f| f(engine.stream))),
        ]
    };
    let _ = env.set_int_array_region(out_ints, 0, &info);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeWrite(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    pcm: JByteArray<'_>,
    offset: jint,
    length: jint,
) -> jint {
    if handle == 0 || offset < 0 || length <= 0 {
        return 0;
    }
    // SAFETY: `handle` is live and single-producer confined to `AudioPlayer`.
    let engine = unsafe { &mut *(handle as *mut AAudioEngine) };
    if engine.disconnected.load(Ordering::Acquire) {
        return -1;
    }
    let bytes_per_frame = engine.channels * 2;
    let off = offset as usize;
    let len = length as usize;
    if len < bytes_per_frame {
        return 0;
    }
    // SAFETY: `pcm` is a valid JNI byte array readable for this call.
    let Ok(elements) = (unsafe { env.get_array_elements(&pcm, ReleaseMode::NoCopyBack) }) else {
        return 0;
    };
    if off.saturating_add(len) > elements.len() {
        return 0;
    }
    let frames = len / bytes_per_frame;
    let write = engine.write_frame.load(Ordering::Relaxed);
    let read = engine.read_frame.load(Ordering::Acquire);
    let used = write.saturating_sub(read) as usize;
    let free = RING_FRAMES.saturating_sub(used);
    let to_write = frames.min(free);
    if to_write == 0 {
        return 0;
    }

    let channels = engine.channels;
    let start = (write & RING_MASK) as usize;
    let first = to_write.min(RING_FRAMES - start);
    let second = to_write - first;
    // SAFETY: `elements` has at least `off + to_write * bytes_per_frame` bytes;
    // little-endian PCM16 bytes match native little-endian i16 on Android ARM/x86.
    unsafe {
        let src = elements.as_ptr().cast::<u8>().add(off);
        ptr::copy_nonoverlapping(
            src,
            engine
                .samples
                .as_mut_ptr()
                .add(start * channels)
                .cast::<u8>(),
            first * bytes_per_frame,
        );
        if second > 0 {
            ptr::copy_nonoverlapping(
                src.add(first * bytes_per_frame),
                engine.samples.as_mut_ptr().cast::<u8>(),
                second * bytes_per_frame,
            );
        }
    }
    engine
        .write_frame
        .store(write + to_write as u64, Ordering::Release);
    to_write as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeRingFrames(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jlong {
    if handle == 0 {
        return 0;
    }
    // SAFETY: `handle` is live.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    let write = engine.write_frame.load(Ordering::Acquire);
    let read = engine.read_frame.load(Ordering::Acquire);
    write.saturating_sub(read) as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeTimestamp(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    out_longs: JLongArray<'_>,
) -> jboolean {
    if handle == 0 {
        return 0;
    }
    // SAFETY: `handle` is live.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    let api = engine.api;
    let mut hw_pos: i64 = 0;
    let mut hw_time_ns: i64 = 0;
    // SAFETY: `engine.stream` is open until `nativeClose`.
    let rc = unsafe {
        (api.get_timestamp)(
            engine.stream,
            CLOCK_MONOTONIC,
            &raw mut hw_pos,
            &raw mut hw_time_ns,
        )
    };
    let hw_read = unsafe { (api.get_frames_read)(engine.stream) }.max(0) as u64;
    let silence = engine.silence_frames.load(Ordering::Relaxed);
    let written = engine.write_frame.load(Ordering::Acquire);
    let logical_head = hw_read.saturating_sub(silence).min(written);

    if rc != AAUDIO_OK || hw_pos <= 0 || hw_time_ns <= 0 {
        let out = [
            logical_head as jlong,
            0,
            logical_head as jlong,
            written as jlong,
        ];
        let _ = env.set_long_array_region(out_longs, 0, &out);
        return 0;
    }
    let logical_pos = (hw_pos as u64).saturating_sub(silence).min(written);
    let out = [
        logical_pos as jlong,
        hw_time_ns,
        logical_head as jlong,
        written as jlong,
    ];
    if env.set_long_array_region(out_longs, 0, &out).is_err() {
        return 0;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeUnderruns(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    if handle == 0 {
        return 0;
    }
    // SAFETY: `handle` is live.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    // SAFETY: `engine.stream` is open.
    let xruns = unsafe { (engine.api.get_xrun_count)(engine.stream) }.max(0);
    let ring = engine.ring_underruns.load(Ordering::Relaxed) as i32;
    xruns.saturating_add(ring)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeTuneBuffer(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    target_frames: jint,
) -> jint {
    if handle == 0 || target_frames <= 0 {
        return 0;
    }
    // SAFETY: `handle` is live.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    // SAFETY: `engine.stream` is open.
    unsafe { (engine.api.set_buffer_size_in_frames)(engine.stream, target_frames) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeIsDisconnected(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jboolean {
    if handle == 0 {
        return 1;
    }
    // SAFETY: `handle` is live.
    let engine = unsafe { &*(handle as *const AAudioEngine) };
    jboolean::from(engine.disconnected.load(Ordering::Acquire))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_oyna_abugeek_mobile_NativeAAudioOutput_nativeClose(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    if handle == 0 {
        return;
    }
    // SAFETY: Caller passes a valid handle from `nativeOpen` exactly once.
    // Closing the AAudio stream joins the real-time callback thread before
    // `Box` drops `AAudioEngine`.
    let engine = unsafe { Box::from_raw(handle as *mut AAudioEngine) };
    if !engine.stream.is_null() {
        unsafe {
            let _ = (engine.api.request_stop)(engine.stream);
            let _ = (engine.api.close_stream)(engine.stream);
        }
    }
}
