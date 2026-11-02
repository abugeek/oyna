//! Native Windows video presenter: D3D11 decode/present and audio timing for
//! the Oyna viewers.
//!
//! The C++ layer in `native/OynaNativeVideoWindows.cpp` owns either a popup
//! HWND or a composition swap chain for a WinUI `SwapChainPanel`, plus a Media
//! Foundation decoder MFT and an `ID3D11VideoProcessor` NV12 -> BGRA
//! conversion. It is the presenter the Tauri app has always used; moving it
//! here (plan 04, M1) lets the WinUI shell link it too, through
//! [`oyna_win_ffi`](../oyna_win_ffi/index.html).
//!
//! The module is empty off Windows: the desktop crates build on macOS and in
//! CI, and only a Windows build compiles the translation unit. Callers that
//! need to feature-detect use [`SUPPORTED`].
//!
//! # Threading
//!
//! One [`Presenter`] runs its own decode/present thread. [`Presenter::push`]
//! copies the access unit into a bounded queue and returns immediately, so a
//! viewer callback thread never waits on the GPU. The input callbacks installed
//! with [`set_input_callbacks`] run on the presenter's window thread.

#![allow(unsafe_code)] // The C ABI boundary is the only unsafe code in this crate.

/// Whether this build contains a native presenter.
pub const SUPPORTED: bool = cfg!(windows);

/// One presenter statistics sample.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PresenterStats {
    /// Access units accepted from the viewer.
    pub frames: u64,
    /// Access units the decoder produced.
    pub decoded: u64,
    /// Frames actually presented.
    pub presented: u64,
    /// Decode or present failures since the presenter was created.
    pub failures: u64,
    /// Presenter status: `0` idle, `1` ready, negative for a failure.
    pub status: i32,
    /// Non-zero when the decoder wants a fresh keyframe.
    pub needs_keyframe: bool,
}

#[cfg(windows)]
mod presenter;

#[cfg(windows)]
pub use presenter::{
    Presenter, keysym_for_vk, set_input_callbacks, set_log_callback, set_present_callback,
    set_relative,
};

/// Codec ids the presenter understands, matching the host's wire ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum Codec {
    /// H.264 Annex-B.
    H264 = 1,
    /// HEVC Annex-B.
    Hevc = 2,
    /// AV1 OBUs.
    Av1 = 3,
}
