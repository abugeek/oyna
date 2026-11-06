//! Native macOS video presentation inside the Tauri window.
//!
//! The Objective-C++ layer in `native-video/OynaNativeVideo.mm` owns an
//! `AVSampleBufferDisplayLayer` added above the WKWebView. It returns `nil`
//! from `-hitTest:`, so pointer, wheel, and keyboard events still reach the
//! React UI and the existing input path is unchanged.
//!
//! Rust routes complete HEVC access units here instead of the webview channel
//! when native presentation is active. WebCodecs remains the fallback.

#![allow(unsafe_code)]
#![allow(clippy::undocumented_unsafe_blocks)]

use serde::Serialize;
#[cfg(target_os = "macos")]
use std::sync::Once;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

#[cfg(target_os = "windows")]
#[path = "native_video_windows.rs"]
mod win;

#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) struct VideoRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[allow(clippy::struct_excessive_bools)]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpu_pixel_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_copies: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocking_waits: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bitstream_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped_frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_underruns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decode_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_jitter_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation_gaps: Option<u64>,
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
        .open("/tmp/oyna-native.log")
        && let Err(error) = writeln!(file, "{line}")
    {
        tracing::warn!(?error, "writeln! failed");
    }
}

pub(crate) fn set_stream_codec(codec: &str) {
    #[cfg(target_os = "macos")]
    {
        let id = u8::from(codec.eq_ignore_ascii_case("av1")) * 3
            + u8::from(codec.eq_ignore_ascii_case("hevc")) * 2
            + u8::from(codec.eq_ignore_ascii_case("h264"));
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

    unsafe extern "C" {
        fn oyna_native_video_set_log_fn(function: Option<extern "C" fn(*const c_char)>);
        fn oyna_native_video_create(
            window: *mut c_void,
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        ) -> *mut c_void;
        fn oyna_native_video_set_frame(
            handle: *mut c_void,
            x: f64,
            y: f64,
            width: f64,
            height: f64,
        );
        fn oyna_native_video_set_visible(handle: *mut c_void, visible: i32);
        fn oyna_native_video_configure(
            handle: *mut c_void,
            codec: i32,
            width: i32,
            height: i32,
            fps: i32,
        );
        fn oyna_native_video_reset(handle: *mut c_void);
        fn oyna_native_video_push(
            handle: *mut c_void,
            bytes: *const u8,
            length: usize,
            pts_us: u64,
            keyframe: i32,
        );
        fn oyna_native_video_stats(
            handle: *mut c_void,
            frames: *mut u64,
            keyframes: *mut u64,
            failures: *mut u64,
            status: *mut i32,
            ready: *mut i32,
        );
        fn oyna_native_video_supports_codec(codec: i32) -> i32;
        fn oyna_native_video_post_test_input(window: *mut c_void, x: f64, y: f64);
    }

    extern "C" fn native_log(message: *const c_char) {
        if message.is_null() {
            return;
        }
        let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
        tracing::info!(target: "oyna::native_video", "{text}");
        super::append_file_log(&text);
    }

    fn ensure_log_hook() {
        LOG_INIT.call_once(|| unsafe {
            oyna_native_video_set_log_fn(Some(native_log));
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
            unsafe {
                oyna_native_video_configure(
                    handle,
                    i32::from(codec),
                    i32::from(stream_width),
                    i32::from(stream_height),
                    i32::from(fps),
                );
                oyna_native_video_set_frame(handle, rect.x, rect.y, rect.width, rect.height);
                oyna_native_video_set_visible(handle, 1);
                oyna_native_video_reset(handle);
            }
            ACTIVE.store(true, Ordering::Relaxed);
            tracing::info!(
                target: "oyna::native_video",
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
                let result = unsafe {
                    window_for_thread.ns_window().map_or_else(
                        |error| Err(format!("ns_window: {error}")),
                        |pointer| {
                            let handle = oyna_native_video_create(
                                pointer,
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            );
                            if handle.is_null() {
                                Err("native video view creation returned null".to_string())
                            } else {
                                oyna_native_video_configure(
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
        unsafe {
            oyna_native_video_reset(handle as *mut c_void);
        }
        tracing::info!(
            target: "oyna::native_video",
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
        unsafe {
            oyna_native_video_set_frame(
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
        unsafe {
            oyna_native_video_set_visible(handle as *mut c_void, 0);
        }
    }

    pub(crate) fn reset_stream() {
        let handle = HANDLE.load(Ordering::Relaxed);
        if handle == 0 {
            return;
        }
        FIRST_PUSH.store(true, Ordering::Relaxed);
        unsafe {
            oyna_native_video_reset(handle as *mut c_void);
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
        unsafe {
            oyna_native_video_push(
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
                unsafe {
                    oyna_native_video_post_test_input(pointer, x, y);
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
        unsafe { oyna_native_video_supports_codec(i32::from(codec)) != 0 }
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
        unsafe {
            oyna_native_video_stats(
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
            decoded: frames,
            presented: frames.saturating_sub(failures),
            failures,
            layer_status: status,
            codec: STREAM_CODEC.load(Ordering::Relaxed),
            ready: ready != 0,
            needs_keyframe: false,
            present_latency_ms: 0.0,
            cpu_pixel_bytes: Some(0),
            gpu_copies: Some(1),
            blocking_waits: Some(0),
            bitstream_bytes: None,
            dropped_frames: Some(failures),
            audio_underruns: Some(0),
            decode_ms: Some(0.0),
            present_jitter_ms: Some(0.0),
            presentation_gaps: Some(failures),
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
#[allow(clippy::too_many_arguments)]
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
