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
//! Milestone M2 of plan 09: capture, encode, display enumeration, refresh-rate
//! matching and the clock. Input injection, clipboard, audio (M3), the mDNS
//! advertiser, the Keychain keystore and the permission probes (M4) are not
//! here yet, so `oyna-host` refuses to serve a viewer and offers only
//! `--list-displays`, `--encodetest` and `--selftest`.
//!
//! `unsafe` lives only in `sys.rs`; every other module is safe Rust.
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
mod capture;
#[cfg(target_os = "macos")]
mod clock;
#[cfg(target_os = "macos")]
pub mod displays;
#[cfg(target_os = "macos")]
mod encoder;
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
