//! The native presenter C ABI.
//!
//! `windows-app/Oyna.WinUI` gives the session window's HWND to
//! [`oyna_presenter_create`] and forwards every access unit from the viewer's
//! video callback to [`oyna_presenter_push`]. Everything below that — the
//! popup HWND, the DXGI swap chain, the Media Foundation decoder and the
//! `ID3D11VideoProcessor` — is in `oyna-win-presenter`, shared with the Tauri
//! adapter.
//!
//! Off Windows the functions are still exported so a C# build can feature
//! detect without a separate DLL: `oyna_presenter_supported` returns 0 and
//! `create` reports `OYNA_ERROR_NOT_AVAILABLE`.

use std::ffi::{c_char, c_void};

use crate::OynaSession;
#[cfg(windows)]
use crate::session::{bind_presenter, install_presenter_callbacks, unbind_presenter};
use crate::strings::fail_message;
use crate::{OYNA_ERROR_INVALID_ARGUMENT, OYNA_OK};

/// One presenter's counters.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OynaPresenterStats {
    /// Access units accepted.
    pub frames: u64,
    /// Access units decoded.
    pub decoded: u64,
    /// Frames presented.
    pub presented: u64,
    /// Decode or present failures.
    pub failures: u64,
    /// `0` idle, positive ready, negative failed.
    pub status: i32,
    /// Non-zero when the decoder needs a keyframe.
    pub needs_keyframe: u8,
    /// Padding; always zero.
    pub reserved: [u8; 3],
    /// First decoded frame on the viewer's performance counter clock.
    pub first_decoded_qpc: i64,
    /// First successful swap chain submission on the same clock.
    pub first_present_qpc: i64,
}

#[cfg(windows)]
pub struct OynaPresenter {
    inner: oyna_win_presenter::Presenter,
}

#[cfg(not(windows))]
pub struct OynaPresenter {
    _unavailable: (),
}

impl std::fmt::Debug for OynaPresenter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaPresenter")
            .finish_non_exhaustive()
    }
}

/// `1` when this build has a native presenter, `0` otherwise.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_presenter_supported() -> i32 {
    i32::from(cfg!(windows))
}

/// Create the overlay for `parent` at `(x, y)`, in that window's client pixels.
///
/// `codec` is `1` H.264, `2` HEVC or `3` AV1. Returns null on failure and
/// writes the reason to `oyna_last_error_message`.
///
/// # Safety
///
/// `parent` must be a live top-level window handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_create(
    parent: *mut c_void,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    codec: i32,
    stream_width: i32,
    stream_height: i32,
    fps: i32,
) -> *mut OynaPresenter {
    if parent.is_null() {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_create: parent is required",
        );
        return std::ptr::null_mut();
    }
    if !(1..=3).contains(&codec) {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_create: codec must be 1 (H.264), 2 (HEVC) or 3 (AV1)",
        );
        return std::ptr::null_mut();
    }
    if width < 2 || height < 2 || stream_width < 2 || stream_height < 2 || fps == 0 {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_create: the surface and stream must be at least 2x2 with fps > 0",
        );
        return std::ptr::null_mut();
    }
    #[cfg(windows)]
    {
        install_presenter_callbacks();
        // SAFETY: `parent` is the caller's live window, per this function's
        // contract.
        if let Some(inner) = unsafe {
            oyna_win_presenter::Presenter::create(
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
        } {
            Box::into_raw(Box::new(OynaPresenter { inner }))
        } else {
            fail_message(
                crate::OYNA_ERROR_INTERNAL,
                "the native presenter could not create its window",
            );
            std::ptr::null_mut()
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (
            parent,
            x,
            y,
            width,
            height,
            codec,
            stream_width,
            stream_height,
            fps,
        );
        fail_message(
            crate::OYNA_ERROR_NOT_AVAILABLE,
            "the native presenter is only built for Windows",
        );
        std::ptr::null_mut()
    }
}

/// Create a composition surface for a WinUI `SwapChainPanel`.
///
/// `capture_window` is the session window to exclude from screen capture in a
/// release build. Call [`oyna_presenter_swap_chain`] with this handle and pass
/// the result to `ISwapChainPanelNative::SetSwapChain`; resize it with
/// [`oyna_presenter_resize`]. Input comes from C#, not the presenter.
///
/// # Safety
///
/// `capture_window` must be a live top-level window handle or null.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn oyna_presenter_create_composition(
    capture_window: *mut c_void,
    width: i32,
    height: i32,
    codec: i32,
    stream_width: i32,
    stream_height: i32,
    fps: i32,
) -> *mut OynaPresenter {
    if !(1..=3).contains(&codec) {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_create_composition: codec must be 1 (H.264), 2 (HEVC) or 3 (AV1)",
        );
        return std::ptr::null_mut();
    }
    if width < 2 || height < 2 || stream_width < 2 || stream_height < 2 || fps == 0 {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_create_composition: the surface and stream must be at least 2x2 with fps > 0",
        );
        return std::ptr::null_mut();
    }
    #[cfg(windows)]
    {
        // SAFETY: `capture_window` is the caller's live window or null, per
        // this function's contract.
        if let Some(inner) = unsafe {
            oyna_win_presenter::Presenter::create_composition(
                capture_window,
                width,
                height,
                codec,
                stream_width,
                stream_height,
                fps,
            )
        } {
            Box::into_raw(Box::new(OynaPresenter { inner }))
        } else {
            fail_message(
                crate::OYNA_ERROR_INTERNAL,
                "the composition presenter could not create its swap chain",
            );
            std::ptr::null_mut()
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (
            capture_window,
            width,
            height,
            codec,
            stream_width,
            stream_height,
            fps,
        );
        fail_message(
            crate::OYNA_ERROR_NOT_AVAILABLE,
            "the native presenter is only built for Windows",
        );
        std::ptr::null_mut()
    }
}

/// Borrowed `IDXGISwapChain1*` for `ISwapChainPanelNative::SetSwapChain`.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_swap_chain(presenter: *mut OynaPresenter) -> *mut c_void {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return std::ptr::null_mut();
    };
    #[cfg(windows)]
    {
        presenter.inner.swap_chain()
    }
    #[cfg(not(windows))]
    {
        let _ = presenter;
        std::ptr::null_mut()
    }
}

/// Request (null, 0), cancel (null, 1), or poll for a PGM frame.
/// Returns zero pending, positive byte count on success, negative on failure.
///
/// # Safety
/// The presenter must be null or live and any non-null buffer writable for capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_picture(
    presenter: *mut OynaPresenter,
    out: *mut u8,
    capacity: i32,
) -> i32 {
    #[cfg(windows)]
    {
        // SAFETY: both pointers meet the caller contract above.
        unsafe {
            presenter
                .as_ref()
                .map_or(-1, |p| p.inner.picture(out, capacity))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (presenter, out, capacity);
        -1
    }
}

/// Resize a composition surface, in physical pixels.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_resize(
    presenter: *mut OynaPresenter,
    width: i32,
    height: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_resize: presenter is required",
        );
    };
    #[cfg(windows)]
    presenter.inner.resize(width, height);
    #[cfg(not(windows))]
    let _ = (presenter, width, height);
    OYNA_OK
}

/// Translate a Win32 virtual key and scan code to the host's X11 keysym.
///
/// Returns `0` when the key has no keysym.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_presenter_keysym(vk: i32, scan: i32) -> u32 {
    #[cfg(windows)]
    {
        oyna_win_presenter::keysym_for_vk(vk, scan)
    }
    #[cfg(not(windows))]
    {
        let _ = (vk, scan);
        0
    }
}

/// Destroy the overlay and join its render thread. Safe to call with null.
///
/// # Safety
///
/// `presenter` must be null or a pointer from [`oyna_presenter_create`] that
/// has not been destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_destroy(presenter: *mut OynaPresenter) {
    if presenter.is_null() {
        return;
    }
    #[cfg(windows)]
    {
        // SAFETY: non-null and live until the drop below.
        if let Some(presenter) = unsafe { presenter.as_ref() } {
            unbind_presenter(presenter.inner.as_ptr().addr());
        }
    }
    // SAFETY: non-null and produced by `Box::into_raw` in create.
    drop(unsafe { Box::from_raw(presenter) });
}

/// Route this presenter's pointer and key events to `session`.
///
/// Each session window binds its own presenter, so several windows can be open
/// at once. Passing a null `session` unbinds.
///
/// # Safety
///
/// `presenter` must be null or a live handle from [`oyna_presenter_create`];
/// `session` must be null or a live session from [`crate::oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_bind_session(
    presenter: *mut OynaPresenter,
    session: *mut OynaSession,
) {
    if presenter.is_null() {
        return;
    }
    #[cfg(windows)]
    {
        // The C++ callbacks carry the inner presenter handle, not this box.
        // SAFETY: `presenter` is live for the call per the contract.
        let Some(presenter) = (unsafe { presenter.as_ref() }) else {
            return;
        };
        let owner = presenter.inner.as_ptr().addr();
        if session.is_null() {
            unbind_presenter(owner);
        } else {
            bind_presenter(owner, session.addr());
        }
    }
    #[cfg(not(windows))]
    let _ = (presenter, session);
}

/// Move and resize the overlay, relative to the parent's client area.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_set_frame(
    presenter: *mut OynaPresenter,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_set_frame: presenter is required",
        );
    };
    #[cfg(windows)]
    presenter.inner.set_frame(x, y, width.max(2), height.max(2));
    #[cfg(not(windows))]
    let _ = (presenter, x, y, width, height);
    OYNA_OK
}

/// Show or hide the overlay.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_set_visible(
    presenter: *mut OynaPresenter,
    visible: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_set_visible: presenter is required",
        );
    };
    #[cfg(windows)]
    presenter.inner.set_visible(visible != 0);
    #[cfg(not(windows))]
    let _ = (presenter, visible);
    OYNA_OK
}

/// Change the codec or stream geometry after a display switch.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_configure(
    presenter: *mut OynaPresenter,
    codec: i32,
    stream_width: i32,
    stream_height: i32,
    fps: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_configure: presenter is required",
        );
    };
    if !(1..=3).contains(&codec) {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_configure: codec must be 1, 2 or 3",
        );
    }
    #[cfg(windows)]
    presenter
        .inner
        .configure(codec, stream_width.max(2), stream_height.max(2), fps.max(1));
    #[cfg(not(windows))]
    let _ = (presenter, codec, stream_width, stream_height, fps);
    OYNA_OK
}

/// Drop the decoder and wait for the next keyframe.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_reset(presenter: *mut OynaPresenter) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_reset: presenter is required",
        );
    };
    #[cfg(windows)]
    presenter.inner.reset();
    #[cfg(not(windows))]
    let _ = presenter;
    OYNA_OK
}

/// Queue one encoded access unit. The bytes are copied before this returns.
///
/// # Safety
///
/// `presenter` must be null or live; `data` must point to `len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_push(
    presenter: *mut OynaPresenter,
    data: *const u8,
    len: usize,
    pts_us: u64,
    keyframe: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_push: presenter is required",
        );
    };
    if data.is_null() || len == 0 {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_push: data is required",
        );
    }
    // SAFETY: `data` is readable for `len` bytes per the contract.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    #[cfg(windows)]
    presenter.inner.push(bytes, pts_us, keyframe != 0);
    #[cfg(not(windows))]
    let _ = (presenter, bytes, pts_us, keyframe);
    OYNA_OK
}

/// Plan 12 R1 prototype: shift the last picture for a wheel delta.
///
/// Only does anything when the viewer process runs with `OYNA_REPROJECT=1`;
/// the next decoded frame replaces the prediction. `dx`/`dy` are Windows wheel
/// units (120 per notch).
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_reproject(presenter: *mut OynaPresenter, dx: i32, dy: i32) {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return;
    };
    #[cfg(windows)]
    {
        presenter.inner.reproject(dx, dy);
    }
    #[cfg(not(windows))]
    {
        let _ = (presenter, dx, dy);
    }
}

/// Copy the presenter counters.
///
/// # Safety
///
/// `presenter` must be null or live; `out_stats` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_stats(
    presenter: *const OynaPresenter,
    out_stats: *mut OynaPresenterStats,
) -> i32 {
    if out_stats.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_stats: out_stats is required",
        );
    }
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_stats: presenter is required",
        );
    };
    #[cfg(windows)]
    let stats = {
        let sample = presenter.inner.stats();
        OynaPresenterStats {
            frames: sample.frames,
            decoded: sample.decoded,
            presented: sample.presented,
            failures: sample.failures,
            status: sample.status,
            needs_keyframe: u8::from(sample.needs_keyframe),
            reserved: [0; 3],
            first_decoded_qpc: sample.first_decoded_qpc,
            first_present_qpc: sample.first_present_qpc,
        }
    };
    #[cfg(not(windows))]
    let stats = {
        let _ = presenter;
        OynaPresenterStats::default()
    };
    // SAFETY: `out_stats` is writable per the contract.
    unsafe { *out_stats = stats };
    OYNA_OK
}

/// Install the process-wide presenter log sink (UTF-8, one line per call).
///
/// # Safety
///
/// `callback` must stay callable until the process exits.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_set_log_callback(
    callback: Option<extern "C" fn(*const c_char)>,
) {
    #[cfg(windows)]
    oyna_win_presenter::set_log_callback(callback);
    #[cfg(not(windows))]
    let _ = callback;
}

/// Whether tearing is allowed, and why not when it is not (plan 08 M3).
///
/// Returns `0` when the presenter should tear, or a refusal code the shell can
/// turn into a sentence: `1` the person turned it off, `2` the window is not
/// full screen, `3` the session is in desk mode. The rule is Rust so the Tauri
/// and WinUI shells cannot disagree about it.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_presenter_tearing_decision(
    game: i32,
    fullscreen: i32,
    person_enabled: i32,
) -> i32 {
    match oyna_win_presenter::tearing_decision(game != 0, fullscreen != 0, person_enabled != 0) {
        Ok(()) => 0,
        Err(oyna_win_presenter::TearingRefusal::PersonOff) => 1,
        Err(oyna_win_presenter::TearingRefusal::Windowed) => 2,
        Err(oyna_win_presenter::TearingRefusal::DeskMode) => 3,
    }
}

/// Asks for tearing presents, which is what lets a VRR panel follow our frames
/// instead of the other way round (plan 08 M3).
///
/// The swap chain is rebuilt on the render thread, so this is safe to call from
/// the UI thread at any time. Whether the machine can actually tear is
/// [`oyna_presenter_tearing_active`], not this.
///
/// # Safety
/// `presenter` must be null or a live handle from [`oyna_presenter_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_set_tearing(
    presenter: *mut OynaPresenter,
    enabled: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_set_tearing: presenter is required",
        );
    };
    #[cfg(windows)]
    presenter.inner.set_tearing(enabled != 0);
    #[cfg(not(windows))]
    let _ = (presenter, enabled);
    OYNA_OK
}

/// Whether the live swap chain actually carries the tearing flag.
///
/// False when the adapter or the OS refused it, so the shell can say "this
/// machine cannot tear" instead of claiming a feature that is not running.
///
/// # Safety
/// `presenter` must be null or a live handle from [`oyna_presenter_create`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_tearing_active(presenter: *const OynaPresenter) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return 0;
    };
    #[cfg(windows)]
    {
        i32::from(presenter.inner.tearing_active())
    }
    #[cfg(not(windows))]
    {
        let _ = presenter;
        0
    }
}

/// Enable or release pointer lock for the bound session.
///
/// # Safety
///
/// `presenter` must be null or live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_presenter_set_relative(
    presenter: *mut OynaPresenter,
    enabled: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(presenter) = (unsafe { presenter.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_presenter_set_relative: presenter is required",
        );
    };
    #[cfg(windows)]
    oyna_win_presenter::set_relative(&presenter.inner, enabled != 0);
    #[cfg(not(windows))]
    let _ = (presenter, enabled);
    OYNA_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tearing_decision_crosses_the_abi_as_a_code() {
        // Allowed.
        assert_eq!(oyna_presenter_tearing_decision(1, 1, 1), 0);
        // The person turned it off.
        assert_eq!(oyna_presenter_tearing_decision(1, 1, 0), 1);
        // Not full screen.
        assert_eq!(oyna_presenter_tearing_decision(1, 0, 1), 2);
        // Desk mode.
        assert_eq!(oyna_presenter_tearing_decision(0, 1, 1), 3);
    }

    #[test]
    fn a_null_presenter_is_not_a_crash() {
        // SAFETY: null is explicitly allowed by both contracts, and both
        // return without touching memory when they see it.
        let active = unsafe { oyna_presenter_tearing_active(std::ptr::null()) };
        assert_eq!(active, 0);
        // SAFETY: as above.
        let set = unsafe { oyna_presenter_set_tearing(std::ptr::null_mut(), 1) };
        assert_ne!(set, OYNA_OK);
    }
}
