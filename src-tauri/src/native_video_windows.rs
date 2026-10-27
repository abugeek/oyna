//! Windows native video presenter.
//!
//! The C++ layer in `native-video-windows/OrchardNativeVideoWindows.cpp` owns an
//! owned popup HWND with a DXGI flip-model swapchain, a Media Foundation decoder
//! MFT, and an `ID3D11VideoProcessor` NV12 -> BGRA conversion. Mouse input is
//! captured by the overlay and emitted as a Tauri event; the React canvas
//! dispatches a matching pointer event so the normal input path is preserved.

// Windows-only FFI: the presenter is compiled out on other targets, so an
// `expect` would be unfulfilled there.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_void};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, mpsc};
use std::time::{Duration, Instant};

use super::{NativeVideoStats, VideoRect};

static HANDLE: AtomicUsize = AtomicUsize::new(0);
static ACTIVE: AtomicBool = AtomicBool::new(false);
static STREAM_CODEC: AtomicU8 = AtomicU8::new(0);
static LOG_INIT: Once = Once::new();
static LAST_SCALE: AtomicU64 = AtomicU64::new(0);
static WINDOW: std::sync::Mutex<Option<tauri::WebviewWindow>> = std::sync::Mutex::new(None);
static PRESENT_LATENCY_US: AtomicU64 = AtomicU64::new(0);
static PTS_RECEIPTS: LazyLock<Mutex<HashMap<u64, Instant>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LAST_RECT: std::sync::Mutex<Option<VideoRect>> = std::sync::Mutex::new(None);
static EVENT_ID: AtomicU64 = AtomicU64::new(1);
static FIRST_INPUT_LOGGED: Once = Once::new();

// SAFETY: these are the C ABI entry points implemented in
// native-video-windows/OrchardNativeVideoWindows.cpp. Pointer arguments are
// only ever values obtained from orchard_native_video_win_create or borrowed
// from a live Rust slice for the duration of the call.
unsafe extern "C" {
    fn orchard_native_video_win_set_log_fn(function: Option<extern "C" fn(*const c_char)>);
    fn orchard_native_video_win_create(
        parent: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    ) -> *mut c_void;
    fn orchard_native_video_win_set_frame(
        handle: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    );
    fn orchard_native_video_win_set_visible(handle: *mut c_void, visible: i32);
    fn orchard_native_video_win_configure(
        handle: *mut c_void,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    );
    fn orchard_native_video_win_reset(handle: *mut c_void);
    fn orchard_native_video_win_push(
        handle: *mut c_void,
        bytes: *const u8,
        length: usize,
        pts_us: u64,
        keyframe: i32,
    );
    fn orchard_native_video_win_stats(
        handle: *mut c_void,
        frames: *mut u64,
        decoded: *mut u64,
        presented: *mut u64,
        failures: *mut u64,
        status: *mut i32,
        needs_keyframe: *mut i32,
    );
    fn orchard_native_video_win_set_input_callback(
        callback: Option<extern "C" fn(i32, i32, i32, i32, i32)>,
    );
    fn orchard_native_video_win_set_key_callback(callback: Option<extern "C" fn(i32, u32)>);
    fn orchard_native_video_win_set_relative_callback(callback: Option<extern "C" fn()>);
    fn orchard_native_video_win_set_present_callback(callback: Option<extern "C" fn(u64)>);
    fn orchard_native_video_win_set_relative(handle: *mut c_void, enabled: i32);
}

fn log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("orchard-native-windows.log")
}

fn append_log(line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
        && let Err(error) = writeln!(file, "{line}")
    {
        tracing::warn!(?error, "writeln! failed");
    }
}

extern "C" fn native_log(message: *const c_char) {
    if message.is_null() {
        return;
    }
    // SAFETY: the C++ Log() helper never passes null and hands over a
    // NUL-terminated buffer that is valid for the duration of this call; we
    // copy it into a String immediately.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    tracing::info!(target: "orchardpane::native_video_win", "{text}");
    append_log(&text);
}

fn ensure_log_hook() {
    LOG_INIT.call_once(|| {
        // SAFETY: the callbacks are plain extern "C" functions with static
        // lifetime. The native layer stores them once and only calls them from
        // its own threads while the process is alive.
        unsafe {
            orchard_native_video_win_set_log_fn(Some(native_log));
            orchard_native_video_win_set_input_callback(Some(native_input));
            orchard_native_video_win_set_key_callback(Some(native_key));
            orchard_native_video_win_set_relative_callback(Some(native_relative_released));
            orchard_native_video_win_set_present_callback(Some(native_present));
        }
    });
}

extern "C" fn native_input(action: i32, x: i32, y: i32, buttons: i32, wheel: i32) {
    let window = WINDOW.lock().ok().and_then(|guard| guard.as_ref().cloned());
    if let Some(window) = window {
        use tauri::Emitter;
        let id = EVENT_ID.fetch_add(1, Ordering::Relaxed);
        let payload = serde_json::json!({
            "x": x,
            "y": y,
            "buttons": buttons,
            "action": action,
            "wheel": wheel,
            "id": id,
        });
        if let Err(error) = window.emit("native-pointer", payload) {
            tracing::debug!(?error, "window.emit failed");
        }
        FIRST_INPUT_LOGGED.call_once(|| {
            append_log(&format!(
                "first native pointer event action={action} framebuffer={x},{y}"
            ));
        });
    }
}
extern "C" fn native_key(down: i32, keysym: u32) {
    let window = WINDOW.lock().ok().and_then(|guard| guard.as_ref().cloned());
    if let Some(window) = window {
        use tauri::Emitter;
        if let Err(error) = window.emit(
            "native-key",
            serde_json::json!({ "down": down != 0, "keysym": keysym }),
        ) {
            tracing::debug!(?error, "window.emit failed");
        }
    }
}

extern "C" fn native_relative_released() {
    append_log("native relative released");
    let window = WINDOW.lock().ok().and_then(|guard| guard.as_ref().cloned());
    if let Some(window) = window {
        use tauri::Emitter;
        if let Err(error) = window.emit("native-relative-released", ()) {
            tracing::debug!(?error, "window.emit failed");
        }
    }
}

extern "C" fn native_present(pts_us: u64) {
    let now = Instant::now();
    if let Ok(mut receipts) = PTS_RECEIPTS.lock()
        && let Some(received) = receipts.remove(&pts_us)
    {
        let micros =
            u64::try_from(now.saturating_duration_since(received).as_micros()).unwrap_or(u64::MAX);
        PRESENT_LATENCY_US.store(micros, Ordering::Relaxed);
    }
}

pub(crate) fn set_relative(enabled: bool) {
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    // SAFETY: HANDLE is only ever a pointer returned by
    // orchard_native_video_win_create. The C++ side posts a window message and
    // does not retain the pointer, and enable() never clears it (the surface
    // lives for the app lifetime), so it stays valid here.
    unsafe {
        orchard_native_video_win_set_relative(handle as *mut c_void, i32::from(enabled));
    }
}

fn store_scale(factor: f64) {
    LAST_SCALE.store(factor.to_bits(), Ordering::Relaxed);
}

fn scale_factor() -> f64 {
    let bits = LAST_SCALE.load(Ordering::Relaxed);
    if bits == 0 { 1.0 } else { f64::from_bits(bits) }
}

fn physical(value: f64, scale: f64) -> i32 {
    (value * scale).round() as i32
}

#[expect(
    clippy::bool_to_int_with_if,
    reason = "the C API expects an integer boolean"
)]
pub(crate) fn set_stream_codec(codec: &str) {
    let id = if codec.eq_ignore_ascii_case("av1") {
        3
    } else if codec.eq_ignore_ascii_case("hevc") {
        2
    } else if codec.eq_ignore_ascii_case("h264") {
        1
    } else {
        0
    };
    STREAM_CODEC.store(id, Ordering::Relaxed);
}

pub(crate) fn supports_codec(codec: u8) -> bool {
    (1..=3).contains(&codec)
}

pub(crate) fn enable(
    window: &tauri::WebviewWindow,
    rect: VideoRect,
    codec: u8,
    stream_width: u16,
    stream_height: u16,
    fps: u16,
) -> Result<(), String> {
    if !(1..=3).contains(&codec) {
        return Err(format!("native video does not support codec id {codec}"));
    }
    ensure_log_hook();
    if let Ok(mut guard) = WINDOW.lock() {
        *guard = Some(window.clone());
    }
    if let Ok(mut guard) = LAST_RECT.lock() {
        *guard = Some(rect);
    }
    let scale = window.scale_factor().unwrap_or(1.0);
    store_scale(scale);
    let x = physical(rect.x, scale);
    let y = physical(rect.y, scale);
    let width = physical(rect.width, scale).max(2);
    let height = physical(rect.height, scale).max(2);
    append_log(&format!(
        "enable request codec={codec} {stream_width}x{stream_height}@{fps} rect={x},{y} {width}x{height} scale={scale}"
    ));

    if HANDLE.load(Ordering::Relaxed) != 0 {
        let handle = HANDLE.load(Ordering::Relaxed) as *mut c_void;
        // SAFETY: the handle was returned by orchard_native_video_win_create
        // and is kept alive for the app lifetime. Every argument is a plain
        // integer; the C++ side copies them into its own config and never
        // stores a Rust pointer.
        unsafe {
            orchard_native_video_win_configure(
                handle,
                i32::from(codec),
                i32::from(stream_width),
                i32::from(stream_height),
                i32::from(fps),
            );
            orchard_native_video_win_set_frame(handle, x, y, width, height);
            orchard_native_video_win_set_visible(handle, 1);
            orchard_native_video_win_reset(handle);
        }
        ACTIVE.store(true, Ordering::Relaxed);
        return Ok(());
    }

    let (sender, receiver) = mpsc::sync_channel::<Result<usize, String>>(1);
    let window_for_thread = window.clone();
    window
        .run_on_main_thread(move || {
            let result = window_for_thread.hwnd().map_or_else(
                |error| Err(format!("hwnd: {error}")),
                |hwnd| {
                    // SAFETY: `hwnd` belongs to the live Tauri window on the
                    // main thread and outlives this synchronous call. On
                    // success the returned pointer is owned by this module and
                    // stored in HANDLE; on failure nothing is retained.
                    let handle = unsafe {
                        orchard_native_video_win_create(
                            hwnd.0 as isize as *mut c_void,
                            x,
                            y,
                            width,
                            height,
                            i32::from(codec),
                            i32::from(stream_width),
                            i32::from(stream_height),
                            i32::from(fps),
                        )
                    };
                    if handle.is_null() {
                        Err("native windows video surface creation failed".to_string())
                    } else {
                        Ok(handle as usize)
                    }
                },
            );
            if let Err(error) = sender.send(result) {
                tracing::debug!(?error, "sender.send failed");
            }
        })
        .map_err(|error| format!("run_on_main_thread: {error}"))?;
    let handle = receiver
        .recv_timeout(Duration::from_secs(5))
        .map_err(|error| format!("native windows video creation timed out: {error}"))??;
    HANDLE.store(handle, Ordering::Relaxed);
    ACTIVE.store(true, Ordering::Relaxed);
    Ok(())
}

pub(crate) fn set_frame(rect: VideoRect) {
    if let Ok(mut guard) = LAST_RECT.lock() {
        *guard = Some(rect);
    }
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    let scale = scale_factor();
    // SAFETY: HANDLE is the live presenter pointer returned by create; the
    // call copies four integers and does not retain anything.
    unsafe {
        orchard_native_video_win_set_frame(
            handle as *mut c_void,
            physical(rect.x, scale),
            physical(rect.y, scale),
            physical(rect.width, scale).max(2),
            physical(rect.height, scale).max(2),
        );
    }
}

pub(crate) fn refresh_frame() {
    let rect = LAST_RECT.lock().ok().and_then(|guard| *guard);
    if let Some(rect) = rect {
        set_frame(rect);
    }
}

pub(crate) fn disable() {
    ACTIVE.store(false, Ordering::Relaxed);
    PRESENT_LATENCY_US.store(0, Ordering::Relaxed);
    if let Ok(mut receipts) = PTS_RECEIPTS.lock() {
        receipts.clear();
    }
    set_relative(false);
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    // SAFETY: the pointer is the live surface created by enable(); this call
    // only posts a message and shows/hides the window.
    unsafe {
        orchard_native_video_win_set_visible(handle as *mut c_void, 0);
    }
}

pub(crate) fn reset_stream() {
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        return;
    }
    // SAFETY: the pointer is the live surface created by enable(); reset sets
    // an atomic flag and notifies the decode thread.
    unsafe {
        orchard_native_video_win_reset(handle as *mut c_void);
    }
}

pub(crate) fn push_frame(data: &[u8], pts_us: u64, keyframe: bool) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) || STREAM_CODEC.load(Ordering::Relaxed) == 0 {
        return false;
    }
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 || data.is_empty() {
        return false;
    }
    if let Ok(mut receipts) = PTS_RECEIPTS.lock() {
        if receipts.len() > 512 {
            receipts.clear();
        }
        receipts.insert(pts_us, Instant::now());
    }
    // SAFETY: `data` is a live borrowed slice for the whole call and the C++
    // side copies it into its queue synchronously; the pointer is never stored.
    // HANDLE is the live surface created by enable().
    unsafe {
        orchard_native_video_win_push(
            handle as *mut c_void,
            data.as_ptr(),
            data.len(),
            pts_us,
            i32::from(keyframe),
        );
    }
    true
}

pub(crate) fn stats() -> NativeVideoStats {
    let handle = HANDLE.load(Ordering::Relaxed);
    if handle == 0 {
        return NativeVideoStats::default();
    }
    let mut frames = 0u64;
    let mut decoded = 0u64;
    let mut presented = 0u64;
    let mut failures = 0u64;
    let mut status = 0i32;
    let mut needs_keyframe = 0i32;
    // SAFETY: HANDLE is the live surface created by enable(); each out pointer
    // points at a local initialised above, and the C++ side only writes the six
    // u64/i32 values through them.
    unsafe {
        orchard_native_video_win_stats(
            handle as *mut c_void,
            &raw mut frames,
            &raw mut decoded,
            &raw mut presented,
            &raw mut failures,
            &raw mut status,
            &raw mut needs_keyframe,
        );
    }
    NativeVideoStats {
        available: true,
        active: ACTIVE.load(Ordering::Relaxed),
        frames,
        keyframes: 0,
        decoded,
        presented,
        codec: STREAM_CODEC.load(Ordering::Relaxed),
        failures,
        layer_status: status,
        ready: status == 1,
        needs_keyframe: needs_keyframe != 0,
        #[expect(
            clippy::cast_precision_loss,
            reason = "metrics intentionally convert integers to floating point"
        )]
        present_latency_ms: (PRESENT_LATENCY_US.load(Ordering::Relaxed) as f64) / 1_000.0,
    }
}
