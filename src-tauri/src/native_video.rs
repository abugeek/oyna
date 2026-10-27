//! Native macOS video presentation inside the Tauri window.
//!
//! The Objective-C++ layer in `native-video/OrchardNativeVideo.mm` owns an
//! `AVSampleBufferDisplayLayer` added above the WKWebView. It returns `nil`
//! from `-hitTest:`, so pointer, wheel, and keyboard events still reach the
//! React UI and the existing input path is unchanged.
//!
//! Rust routes complete HEVC access units here instead of the webview channel
//! when native presentation is active. WebCodecs remains the fallback.

// macOS-only FFI: the unsafe calls below are compiled out on other targets, so
// an `expect` would be unfulfilled there.
#![allow(unsafe_code)]

use serde::Serialize;
#[cfg(target_os = "macos")]
use std::sync::Once;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

#[cfg(target_os = "windows")]
#[path = "native_video_windows.rs"]
mod win;

#[derive(Clone, Copy, Debug)]
pub(crate) struct VideoRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent configuration switches are clearer as booleans"
)]
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NativeVideoStats {
    pub available: bool,
    pub active: bool,
    pub frames: u64,
    pub keyframes: u64,
    pub decoded: u64,
    pub presented: u64,
    pub codec: u8,
    pub failures: u64,
    pub layer_status: i32,
    pub ready: bool,
    pub needs_keyframe: bool,
    pub present_latency_ms: f64,
}

#[cfg(target_os = "macos")]
static HANDLE: AtomicUsize = AtomicUsize::new(0);
#[cfg(target_os = "macos")]
static ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static STREAM_CODEC: AtomicU8 = AtomicU8::new(0);
#[cfg(target_os = "macos")]
static LOG_INIT: Once = Once::new();
#[cfg(target_os = "macos")]
static FIRST_PUSH: AtomicBool = AtomicBool::new(true);
#[cfg(target_os = "macos")]
static LAST_RECT: std::sync::Mutex<Option<VideoRect>> = std::sync::Mutex::new(None);

/// Mirror the native layer's state machine to a file because a bundled macOS
/// app launched by LaunchServices has no attached stderr. This is the only
/// log an end-to-end test can read back over SSH.
#[cfg(target_os = "macos")]
pub(crate) fn append_file_log(line: &str) {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/orchard-native.log")
        && let Err(error) = writeln!(file, "{line}")
    {
        tracing::warn!(?error, "writeln! failed");
    }
}

pub(crate) fn set_stream_codec(codec: &str) {
    #[cfg(target_os = "macos")]
    {
        let id = if codec.eq_ignore_ascii_case("av1") {
            3
        } else if codec.eq_ignore_ascii_case("hevc") {
            2
        } else {
            u8::from(codec.eq_ignore_ascii_case("h264"))
        };
        STREAM_CODEC.store(id, Ordering::Relaxed);
    }
    #[cfg(target_os = "windows")]
    win::set_stream_codec(codec);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = codec;
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{
        ACTIVE, FIRST_PUSH, HANDLE, LAST_RECT, LOG_INIT, NativeVideoStats, Ordering, STREAM_CODEC,
        VideoRect,
    };
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::mpsc;
    use std::time::Duration;

    // SAFETY: these are the C ABI entry points implemented in
    // native-video/OrchardNativeVideo.mm. Pointer arguments are only values
    // returned by orchard_native_video_create or borrowed from a live Rust
    // slice for the duration of the call.
    unsafe extern "C" {
        fn orchard_native_video_set_log_fn(function: Option<extern "C" fn(*const c_char)>);
        fn orchard_native_video_create(
            window: *mut c_void,
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        ) -> *mut c_void;
        fn orchard_native_video_set_frame(
            handle: *mut c_void,
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        );
        fn orchard_native_video_set_visible(handle: *mut c_void, visible: i32);
        fn orchard_native_video_configure(
            handle: *mut c_void,
            codec: i32,
            width: i32,
            height: i32,
            fps: i32,
        );
        fn orchard_native_video_reset(handle: *mut c_void);
        fn orchard_native_video_push(
            handle: *mut c_void,
            bytes: *const u8,
            length: usize,
            pts_us: u64,
            keyframe: i32,
        );
        fn orchard_native_video_stats(
            handle: *mut c_void,
            frames: *mut u64,
            keyframes: *mut u64,
            failures: *mut u64,
            status: *mut i32,
            ready: *mut i32,
        );
        fn orchard_native_video_supports_codec(codec: i32) -> i32;
        fn orchard_native_video_post_test_input(window: *mut c_void, x: f64, y: f64);
    }

    extern "C" fn native_log(message: *const c_char) {
        if message.is_null() {
            return;
        }
        // SAFETY: the C++ Log() helper never passes null and hands over a
        // NUL-terminated buffer valid for this call; we copy it immediately.
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        tracing::info!(target: "orchardpane::native_video", "{text}");
        super::append_file_log(&text);
    }

    fn ensure_log_hook() {
        // SAFETY: `native_log` is an extern "C" fn with static lifetime; the
        // native layer stores it once and calls it from its own queue.
        LOG_INIT.call_once(|| unsafe {
            orchard_native_video_set_log_fn(Some(native_log));
        });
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
        *LAST_RECT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rect);
        super::append_file_log(&format!(
            "enable request {}x{}@{fps} rect={:.0},{:.0} {:.0}x{:.0}",
            stream_width, stream_height, rect.x, rect.y, rect.width, rect.height
        ));
        if HANDLE.load(Ordering::Relaxed) != 0 {
            let handle = HANDLE.load(Ordering::Relaxed) as *mut c_void;
            // SAFETY: the handle was returned by orchard_native_video_create
            // and lives until process exit. All arguments are plain values; no
            // Rust pointer is retained.
            unsafe {
                orchard_native_video_configure(
                    handle,
                    i32::from(codec),
                    i32::from(stream_width),
                    i32::from(stream_height),
                    i32::from(fps),
                );
                orchard_native_video_set_frame(handle, rect.x, rect.y, rect.width, rect.height);
                orchard_native_video_set_visible(handle, 1);
                orchard_native_video_reset(handle);
            }
            ACTIVE.store(true, Ordering::Relaxed);
            tracing::info!(
                target: "orchardpane::native_video",
                width = stream_width,
                height = stream_height,
                fps,
                "native video re-enabled"
            );
            return Ok(());
        }

        let (sender, receiver) = mpsc::sync_channel::<Result<usize, String>>(1);
        let window_for_thread = window.clone();
        window
            .run_on_main_thread(move || {
                // SAFETY: this runs on the main thread, where ns_window() is
                // legal; the returned NSView pointer belongs to the live Tauri
                // window and outlives the call. On success the native view
                // takes ownership of the pointer we store in HANDLE.
                let result = unsafe {
                    window_for_thread.ns_window().map_or_else(
                        |error| Err(format!("ns_window: {error}")),
                        |pointer| {
                            let handle = orchard_native_video_create(
                                pointer,
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            );
                            if handle.is_null() {
                                Err("native video view creation returned null".to_string())
                            } else {
                                orchard_native_video_configure(
                                    handle,
                                    i32::from(codec),
                                    i32::from(stream_width),
                                    i32::from(stream_height),
                                    i32::from(fps),
                                );
                                Ok(handle as usize)
                            }
                        },
                    )
                };
                if let Err(error) = sender.send(result) {
                    tracing::debug!(?error, "sender.send failed");
                }
            })
            .map_err(|error| format!("run_on_main_thread: {error}"))?;
        let handle = receiver
            .recv_timeout(Duration::from_secs(3))
            .map_err(|error| format!("native video creation timed out: {error}"))??;
        HANDLE.store(handle, Ordering::Relaxed);
        ACTIVE.store(true, Ordering::Relaxed);
        // SAFETY: just created on the main thread and stored in HANDLE; the
        // reset only schedules work on the native queue.
        unsafe {
            orchard_native_video_reset(handle as *mut c_void);
        }
        tracing::info!(
            target: "orchardpane::native_video",
            width = stream_width,
            height = stream_height,
            fps,
            "native video surface enabled"
        );
        Ok(())
    }

    pub(crate) fn set_frame(rect: VideoRect) {
        *LAST_RECT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(rect);
        let handle = HANDLE.load(Ordering::Relaxed);
        if handle == 0 {
            return;
        }
        // SAFETY: HANDLE is the live view created by enable(); the call copies
        // four floats and retains nothing.
        unsafe {
            orchard_native_video_set_frame(
                handle as *mut c_void,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
            );
        }
    }

    pub(crate) fn disable() {
        ACTIVE.store(false, Ordering::Relaxed);
        let handle = HANDLE.load(Ordering::Relaxed);
        if handle == 0 {
            return;
        }
        super::append_file_log("disable request");
        // SAFETY: HANDLE is the live view created by enable(); this only hides
        // the layer.
        unsafe {
            orchard_native_video_set_visible(handle as *mut c_void, 0);
        }
    }

    pub(crate) fn reset_stream() {
        let handle = HANDLE.load(Ordering::Relaxed);
        if handle == 0 {
            return;
        }
        FIRST_PUSH.store(true, Ordering::Relaxed);
        // SAFETY: HANDLE is the live view created by enable(); reset schedules
        // work on the native queue and retains no Rust pointer.
        unsafe {
            orchard_native_video_reset(handle as *mut c_void);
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
        if FIRST_PUSH.swap(false, Ordering::Relaxed) {
            super::append_file_log(&format!(
                "routing first frame to native layer: {} bytes pts={pts_us} keyframe={keyframe}",
                data.len()
            ));
        }
        // SAFETY: `data` is a live borrowed slice for the whole call; the
        // native layer copies it into an NSData before returning and retains
        // nothing from the Rust side. HANDLE is the live view created by
        // enable().
        unsafe {
            orchard_native_video_push(
                handle as *mut c_void,
                data.as_ptr(),
                data.len(),
                pts_us,
                i32::from(keyframe),
            );
        }
        true
    }

    pub(crate) fn post_test_input(window: &tauri::WebviewWindow) {
        let rect = *LAST_RECT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(rect) = rect else {
            super::append_file_log("test input: no native rect recorded");
            return;
        };
        let x = rect.x + rect.width / 2.0;
        let y = rect.y + rect.height / 2.0;
        let window = window.clone();
        let window_for_thread = window.clone();
        let result = window.run_on_main_thread(move || {
            if let Ok(pointer) = window_for_thread.ns_window() {
                // SAFETY: runs on the main thread and uses the live window's
                // NSView pointer only for the duration of the call.
                unsafe {
                    orchard_native_video_post_test_input(pointer, x, y);
                }
            }
        });
        if let Err(error) = result {
            super::append_file_log(&format!("test input: {error}"));
        }
    }

    pub(crate) fn supports_codec(codec: u8) -> bool {
        if codec == 0 || codec > 3 {
            return false;
        }
        // SAFETY: pure query with an integer argument; no pointers are passed.
        unsafe { orchard_native_video_supports_codec(i32::from(codec)) != 0 }
    }

    pub(crate) fn stats() -> NativeVideoStats {
        let handle = HANDLE.load(Ordering::Relaxed);
        if handle == 0 {
            return NativeVideoStats::default();
        }
        let mut frames = 0u64;
        let mut keyframes = 0u64;
        let mut failures = 0u64;
        let mut status = 0i32;
        let mut ready = 0i32;
        // SAFETY: HANDLE is the live view created by enable(); every out
        // pointer refers to a local initialised above and the native side only
        // writes u64/i32 values through them.
        unsafe {
            orchard_native_video_stats(
                handle as *mut c_void,
                &raw mut frames,
                &raw mut keyframes,
                &raw mut failures,
                &raw mut status,
                &raw mut ready,
            );
        }
        NativeVideoStats {
            available: true,
            active: ACTIVE.load(Ordering::Relaxed),
            frames,
            keyframes,
            decoded: 0,
            presented: 0,
            failures,
            layer_status: status,
            codec: STREAM_CODEC.load(Ordering::Relaxed),
            ready: ready != 0,
            needs_keyframe: false,
            present_latency_ms: 0.0,
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::{
    disable, enable, post_test_input, push_frame, reset_stream, set_frame, stats, supports_codec,
};

#[cfg(target_os = "windows")]
pub(crate) use win::{
    disable, enable, push_frame, refresh_frame, reset_stream, set_frame, set_relative, stats,
    supports_codec,
};

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod stub {
    use super::{NativeVideoStats, VideoRect};

    pub(crate) fn enable(
        _window: &tauri::WebviewWindow,
        _rect: VideoRect,
        _codec: u8,
        _stream_width: u16,
        _stream_height: u16,
        _fps: u16,
    ) -> Result<(), String> {
        Err("native video is only available on macOS".to_string())
    }

    pub(crate) fn set_frame(_rect: VideoRect) {}

    pub(crate) fn disable() {}

    pub(crate) fn reset_stream() {}

    pub(crate) fn push_frame(_data: &[u8], _pts_us: u64, _keyframe: bool) -> bool {
        false
    }

    pub(crate) fn stats() -> NativeVideoStats {
        NativeVideoStats::default()
    }

    pub(crate) fn supports_codec(_codec: u8) -> bool {
        false
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) use stub::{
    disable, enable, push_frame, reset_stream, set_frame, stats, supports_codec,
};

#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub(crate) async fn enable_native_video(
    window: tauri::WebviewWindow,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    stream_width: u16,
    stream_height: u16,
    fps: u16,
    codec: u8,
) -> Result<NativeVideoStats, String> {
    if width < 2.0 || height < 2.0 {
        return Err("native video rect is too small".to_string());
    }
    enable(
        &window,
        VideoRect {
            x,
            y,
            width,
            height,
        },
        codec,
        stream_width,
        stream_height,
        fps,
    )?;
    Ok(stats())
}

#[tauri::command]
pub(crate) fn set_native_video_frame(x: f64, y: f64, width: f64, height: f64) {
    if width >= 2.0 && height >= 2.0 {
        set_frame(VideoRect {
            x,
            y,
            width,
            height,
        });
    }
}

#[tauri::command]
pub(crate) fn disable_native_video() {
    disable();
}

#[tauri::command]
pub(crate) fn set_native_relative(enabled: bool) {
    #[cfg(target_os = "windows")]
    set_relative(enabled);
    #[cfg(not(target_os = "windows"))]
    let _ = enabled;
}

#[tauri::command]
pub(crate) fn native_video_stats() -> NativeVideoStats {
    stats()
}

/// Whether the native presenter can decode a wire codec id (1 H.264, 2 HEVC,
/// 3 AV1) on this machine. The UI uses this before offering AV1 on macOS,
/// where VideoToolbox AV1 needs an M3/A17 Pro or newer.
#[tauri::command]
pub(crate) fn native_video_supports_codec(codec: u8) -> bool {
    supports_codec(codec)
}

/// The Swift package ships a copy of the canonical OPV2 header because SwiftPM
/// cannot include files outside the package directory. Keep the copy
/// byte-identical; this test is the CI guard until the header is generated by
/// cbindgen (cross-workstream request to WS-12).
#[cfg(test)]
mod header_sync_tests {
    #[test]
    fn macos_host_opv2_header_matches_canonical() {
        let canonical = include_str!("../../crates/orchard-transport/include/opv2.h");
        let copy = include_str!("../../macos-host/Sources/COPV2/include/opv2.h");
        assert_eq!(
            canonical, copy,
            "macos-host/Sources/COPV2/include/opv2.h drifted from the canonical OPV2 header"
        );
    }
}
