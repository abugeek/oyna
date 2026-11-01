//! macOS capture and encode backend for the Oyna host engine.
//!
//! This crate is one implementation of [`oyna_host_engine::backend`]'s
//! `DisplaySource`/`CaptureHandle` pair: ScreenCaptureKit captures the display
//! as IOSurface-backed NV12 and hands each buffer straight to VideoToolbox, so
//! there is no copy and no colour conversion between capture and encode. The
//! engine only ever sees encoded Annex-B bytes.
//!
//! The behaviour is a port of the Swift host's `ScreenCapturer`, `VideoEncoder`,
//! `DisplayMode` and the `--encodetest`/`--selftest` commands, not a redesign:
//!
//! - encoder: hardware encoder + low-latency rate control first, the named AVE
//!   hardware encoder second, the default encoder last; constant quality 0.72
//!   with `DataRateLimits`, then native VBR, then average bitrate;
//! - capture: NV12 video range, `scalesToFit`, queue depth 3, `1/fps` (90% of
//!   it above 30 fps) frame intervals, only `SCFrameStatus.complete` frames
//!   forwarded;
//! - output: Annex-B with the parameter sets in front of every keyframe, PTS
//!   rebased to the first frame.
//!
//! # Scope
//!
//! Milestones M2 to M4 of plan 09: capture, encode, display enumeration,
//! refresh-rate matching, the clock, pointer and keyboard injection, the text
//! clipboard, the CLI prompts, the device keystore (Keychain with the mode-0600
//! file fallback) and `oyna-device`'s pairing/trust acceptor, so `oyna-host`
//! serves a real viewer on the wire. Audio (ScreenCaptureKit → Opus) and the
//! dns-sd advertiser are still missing and are advertised off.
//!
//! `unsafe` lives only in `sys.rs` and the `ffi_*` modules; every other module
//! is safe Rust.
//!
//! # Threading
//!
//! Objective-C objects are not `Send`, so one capture thread owns the
//! `SCStream` and the `VTCompressionSession`. ScreenCaptureKit calls back on its
//! own serial user-interactive queue, which feeds the encoder directly, and the
//! engine thread only sends commands (reconfigure, bitrate, frame rate,
//! keyframe, stop) over a channel.

pub mod annexb;

#[cfg(target_os = "macos")]
pub mod backend;
#[cfg(target_os = "macos")]
mod capture;
#[cfg(target_os = "macos")]
pub mod clipboard;
#[cfg(target_os = "macos")]
mod clock;
#[cfg(target_os = "macos")]
pub mod displays;
#[cfg(target_os = "macos")]
mod encoder;
#[cfg(target_os = "macos")]
pub mod ffi_clipboard;
#[cfg(target_os = "macos")]
pub mod ffi_event;
#[cfg(target_os = "macos")]
pub mod ffi_host;
#[cfg(target_os = "macos")]
pub mod input;
#[cfg(target_os = "macos")]
pub mod keystore;
#[cfg(target_os = "macos")]
pub mod mock;
#[cfg(target_os = "macos")]
pub mod prompter;
#[cfg(target_os = "macos")]
mod sys;
#[cfg(target_os = "macos")]
pub mod testing;

#[cfg(target_os = "macos")]
pub use capture::{CaptureStats, MacDisplaySource};
#[cfg(target_os = "macos")]
pub use clock::MacClock;
#[cfg(target_os = "macos")]
pub use displays::{
    DisplayModeInfo, DisplayRow, RefreshChoice, choose_refresh_mode, fit_size, match_refresh,
};
#[cfg(target_os = "macos")]
pub use encoder::{DEFAULT_QUALITY_FACTOR, EncoderCallback, RateControl};
