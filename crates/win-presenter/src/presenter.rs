//! The Windows implementation: a thin, safe wrapper over the C ABI.

use std::ffi::{c_char, c_void};
use std::ptr::NonNull;

use crate::PresenterStats;

unsafe extern "C" {
    fn oyna_native_video_win_set_log_fn(function: Option<extern "C" fn(*const c_char)>);
    fn oyna_native_video_win_set_input_callback(
        function: Option<extern "C" fn(*mut c_void, i32, i32, i32, i32, i32)>,
    );
    fn oyna_native_video_win_set_key_callback(
        function: Option<extern "C" fn(*mut c_void, i32, u32)>,
    );
    fn oyna_native_video_win_set_relative_callback(function: Option<extern "C" fn(*mut c_void)>);
    fn oyna_native_video_win_set_present_callback(function: Option<extern "C" fn(u64)>);
    fn oyna_native_video_win_set_relative(handle: *mut c_void, enabled: i32);
    fn oyna_native_video_win_create(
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
    fn oyna_native_video_win_create_composition(
        capture_window: *mut c_void,
        width: i32,
        height: i32,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    ) -> *mut c_void;
    fn oyna_native_video_win_picture(handle: *mut c_void, out: *mut u8, capacity: i32) -> i32;
    fn oyna_native_video_win_swap_chain(handle: *mut c_void) -> *mut c_void;
    fn oyna_native_video_win_resize(handle: *mut c_void, width: i32, height: i32);
    fn oyna_native_video_win_keysym_for_vk(vk: i32, scan: i32) -> u32;
    fn oyna_native_video_win_destroy(handle: *mut c_void);
    fn oyna_native_video_win_set_frame(
        handle: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    );
    fn oyna_native_video_win_set_visible(handle: *mut c_void, visible: i32);
    fn oyna_native_video_win_configure(
        handle: *mut c_void,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    );
    fn oyna_native_video_win_reset(handle: *mut c_void);
    fn oyna_native_video_win_set_tearing(handle: *mut c_void, enabled: i32);
    fn oyna_native_video_win_tearing_active(handle: *mut c_void) -> i32;
    fn oyna_native_video_win_reproject(handle: *mut c_void, dx: i32, dy: i32);
    fn oyna_native_video_win_push(
        handle: *mut c_void,
        bytes: *const u8,
        length: usize,
        pts_us: u64,
        keyframe: i32,
    );
    fn oyna_native_video_win_stats(
        handle: *mut c_void,
        frames: *mut u64,
        decoded: *mut u64,
        presented: *mut u64,
        failures: *mut u64,
        status: *mut i32,
        needs_keyframe: *mut i32,
        first_decoded_qpc: *mut i64,
        first_present_qpc: *mut i64,
    );
}

/// One native video surface.
///
/// The handle is safe to push to from any thread. Drop it only after the
/// owning window is gone: destroying it joins the render thread.
pub struct Presenter {
    handle: NonNull<c_void>,
}

// SAFETY: the C++ side guards its queue with a mutex, the render thread owns
// the swap chain, and every exported operation is callable from any thread.
unsafe impl Send for Presenter {}
// SAFETY: as above; the handle is immutable from Rust's point of view.
unsafe impl Sync for Presenter {}

impl std::fmt::Debug for Presenter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Presenter")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

impl Presenter {
    /// Create the surface as a popup anchored to `parent` at `(x, y)`.
    ///
    /// `codec` is `1` H.264, `2` HEVC or `3` AV1; `stream_width`/`stream_height`
    /// describe the encoded frames and `fps` paces the swap chain.
    ///
    /// # Safety
    ///
    /// `parent` must be a live top-level window handle that outlives the
    /// presenter.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // The C ABI's shape; a builder buys nothing here.
    pub unsafe fn create(
        parent: *mut c_void,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    ) -> Option<Self> {
        // SAFETY: all pointers are integers or the caller's live window handle;
        // the C++ side validates the parent and returns null on failure.
        let handle = unsafe {
            oyna_native_video_win_create(
                parent,
                x,
                y,
                width,
                height,
                codec,
                stream_width,
                stream_height,
                fps,
            )
        };
        NonNull::new(handle).map(|handle| Self { handle })
    }

    /// Create a composition surface for a WinUI `SwapChainPanel`.
    ///
    /// `capture_window` is the session window to exclude from screen capture
    /// in a release build. The swap chain exists before this returns; hand
    /// [`Presenter::swap_chain`] to `ISwapChainPanelNative::SetSwapChain`.
    ///
    /// # Safety
    ///
    /// `capture_window` must be a live top-level window handle or null.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // The C ABI's shape; a builder buys nothing here.
    pub unsafe fn create_composition(
        capture_window: *mut c_void,
        width: i32,
        height: i32,
        codec: i32,
        stream_width: i32,
        stream_height: i32,
        fps: i32,
    ) -> Option<Self> {
        // SAFETY: the window is the caller's live handle or null; the C++ side
        // validates the remaining arguments and returns null on failure.
        let handle = unsafe {
            oyna_native_video_win_create_composition(
                capture_window,
                width,
                height,
                codec,
                stream_width,
                stream_height,
                fps,
            )
        };
        NonNull::new(handle).map(|handle| Self { handle })
    }

    /// The composition swap chain, borrowed for `SetSwapChain`.
    #[must_use]
    pub fn swap_chain(&self) -> *mut c_void {
        // SAFETY: `self.handle` came from create and is alive until drop.
        unsafe { oyna_native_video_win_swap_chain(self.handle.as_ptr()) }
    }

    /// Request, cancel or retrieve one in-memory PGM picture.
    ///
    /// # Safety
    /// A non-null buffer must be writable for capacity bytes during the call.
    pub unsafe fn picture(&self, out: *mut u8, capacity: i32) -> i32 {
        // SAFETY: the presenter is live and the caller supplied the writable buffer.
        unsafe { oyna_native_video_win_picture(self.handle.as_ptr(), out, capacity) }
    }

    /// Resize the composition surface, in physical pixels.
    pub fn resize(&self, width: i32, height: i32) {
        // SAFETY: `self.handle` came from create and is alive until drop.
        unsafe { oyna_native_video_win_resize(self.handle.as_ptr(), width.max(2), height.max(2)) };
    }

    /// Move and resize the overlay, in pixels relative to the parent client area.
    pub fn set_frame(&self, x: i32, y: i32, width: i32, height: i32) {
        // SAFETY: `self.handle` came from `create` and is alive until drop.
        unsafe { oyna_native_video_win_set_frame(self.handle.as_ptr(), x, y, width, height) };
    }

    /// Show or hide the overlay.
    pub fn set_visible(&self, visible: bool) {
        // SAFETY: `self.handle` came from `create` and is alive until drop.
        unsafe { oyna_native_video_win_set_visible(self.handle.as_ptr(), i32::from(visible)) };
    }

    /// Ask for tearing presents, which is what lets a VRR panel follow our
    /// frames instead of the other way round (plan 08 M3).
    ///
    /// The swap chain is rebuilt on the render thread, so this is safe to call
    /// from the UI thread at any time. Whether the machine can actually tear is
    /// [`Presenter::tearing_active`], not this.
    pub fn set_tearing(&self, enabled: bool) {
        // SAFETY: `self.handle` came from create and is alive until drop.
        unsafe {
            oyna_native_video_win_set_tearing(self.handle.as_ptr(), i32::from(enabled));
        }
    }

    /// Whether the live swap chain actually carries the tearing flag.
    ///
    /// False when the adapter or the OS refused it, so a shell can say "this
    /// machine cannot tear" instead of claiming a feature that is not running.
    #[must_use]
    pub fn tearing_active(&self) -> bool {
        // SAFETY: `self.handle` came from create and is alive until drop.
        unsafe { oyna_native_video_win_tearing_active(self.handle.as_ptr()) != 0 }
    }

    /// Change the codec or stream geometry after a display switch.
    pub fn configure(&self, codec: i32, stream_width: i32, stream_height: i32, fps: i32) {
        // SAFETY: `self.handle` came from `create` and is alive until drop.
        unsafe {
            oyna_native_video_win_configure(
                self.handle.as_ptr(),
                codec,
                stream_width,
                stream_height,
                fps,
            );
        }
    }

    /// Shift the last presented picture for a wheel delta (plan 12 R1).
    ///
    /// Only has an effect when the viewer runs with `OYNA_REPROJECT=1`; the
    /// next real frame replaces the prediction. `dx`/`dy` are Windows wheel
    /// units (120 per notch), and the surface decides the pixel shift.
    pub fn reproject(&self, dx: i32, dy: i32) {
        // SAFETY: `self.handle` came from `create` and is alive until drop.
        unsafe { oyna_native_video_win_reproject(self.handle.as_ptr(), dx, dy) };
    }

    /// Drop the decoder and wait for the next keyframe.
    pub fn reset(&self) {
        // SAFETY: `self.handle` came from `create` and is alive until drop.
        unsafe { oyna_native_video_win_reset(self.handle.as_ptr()) };
    }

    /// Queue one encoded access unit. The bytes are copied before this returns.
    pub fn push(&self, data: &[u8], pts_us: u64, keyframe: bool) {
        if data.is_empty() {
            return;
        }
        // SAFETY: `data` is a live slice for the call and `self.handle` is live.
        unsafe {
            oyna_native_video_win_push(
                self.handle.as_ptr(),
                data.as_ptr(),
                data.len(),
                pts_us,
                i32::from(keyframe),
            );
        }
    }

    /// The opaque handle the input callbacks receive as their `owner`.
    #[must_use]
    pub fn as_ptr(&self) -> *mut c_void {
        self.handle.as_ptr()
    }

    /// Sample the decode/present counters.
    #[must_use]
    pub fn stats(&self) -> PresenterStats {
        let mut frames = 0;
        let mut decoded = 0;
        let mut presented = 0;
        let mut failures = 0;
        let mut status = 0;
        let mut needs_keyframe = 0;
        let mut first_decoded_qpc = 0;
        let mut first_present_qpc = 0;
        // SAFETY: every out pointer is a live local, `self.handle` is live.
        unsafe {
            oyna_native_video_win_stats(
                self.handle.as_ptr(),
                &raw mut frames,
                &raw mut decoded,
                &raw mut presented,
                &raw mut failures,
                &raw mut status,
                &raw mut needs_keyframe,
                &raw mut first_decoded_qpc,
                &raw mut first_present_qpc,
            );
        }
        PresenterStats {
            frames,
            decoded,
            presented,
            failures,
            status,
            needs_keyframe: needs_keyframe != 0,
            first_decoded_qpc,
            first_present_qpc,
        }
    }

    /// Sample the media path and pipeline efficiency counters (04-M7 / D11).
    #[must_use]
    pub fn media_path_stats(&self) -> crate::MediaPathStats {
        let stats = self.stats();
        let dropped = stats.frames.saturating_sub(stats.presented);
        crate::MediaPathStats {
            cpu_pixel_bytes: 0, // Direct3D 11 hardware decoder produces GPU NV12 texture -> 0 CPU bytes.
            gpu_copies: u64::from(stats.presented > 0), // VideoProcessor -> SwapChain backbuffer.
            blocking_waits: 0,  // DXGI waitable swap chain / non-blocking push.
            bitstream_bytes: 0,
            allocations: 0,
            frames_waiting_for_present: u32::try_from(stats.frames.saturating_sub(stats.decoded))
                .unwrap_or(0),
            dropped_frames: dropped,
            audio_underruns: 0,
            decode_ms: 0.0,
            present_latency_ms: 0.0,
            present_jitter_ms: 0.0,
            presentation_gaps: stats.failures,
        }
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        // SAFETY: `self.handle` is the unique handle from `create`; this runs once.
        unsafe { oyna_native_video_win_destroy(self.handle.as_ptr()) };
    }
}

/// Install the process-wide presenter log sink.
pub fn set_log_callback(callback: Option<extern "C" fn(*const c_char)>) {
    // SAFETY: the C++ side only stores the function pointer.
    unsafe { oyna_native_video_win_set_log_fn(callback) };
}

/// Install the pointer/key sinks.
///
/// The C++ overlay owns the popup window, so it is the window that receives
/// mouse and keyboard events; these callbacks forward them to the session.
pub fn set_input_callbacks(
    pointer: Option<extern "C" fn(*mut c_void, i32, i32, i32, i32, i32)>,
    key: Option<extern "C" fn(*mut c_void, i32, u32)>,
    relative_released: Option<extern "C" fn(*mut c_void)>,
) {
    // SAFETY: the C++ side only stores the function pointers.
    unsafe {
        oyna_native_video_win_set_input_callback(pointer);
        oyna_native_video_win_set_key_callback(key);
        oyna_native_video_win_set_relative_callback(relative_released);
    }
}

/// Install the callback that reports a presented frame's PTS.
pub fn set_present_callback(callback: Option<extern "C" fn(u64)>) {
    // SAFETY: the C++ side only stores the function pointer.
    unsafe { oyna_native_video_win_set_present_callback(callback) };
}

/// Translate a Win32 virtual key and scan code to the host's X11 keysym.
///
/// Returns `0` when the key has no keysym.
#[must_use]
pub fn keysym_for_vk(vk: i32, scan: i32) -> u32 {
    // SAFETY: the C++ side reads only its arguments and the process keyboard
    // state; no pointer crosses the boundary.
    unsafe { oyna_native_video_win_keysym_for_vk(vk, scan) }
}

/// Enable or release pointer lock on one presenter.
pub fn set_relative(presenter: &Presenter, enabled: bool) {
    // SAFETY: `presenter.handle` came from `create` and is alive.
    unsafe { oyna_native_video_win_set_relative(presenter.handle.as_ptr(), i32::from(enabled)) };
}
