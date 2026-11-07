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
//!   rebased to the first frame — the origin [`timeline::MediaTimeline`] shares
//!   with the audio thread, so both streams land on one playout clock.
//!
//! # Scope
//!
//! Milestones M2 to M4 of plan 09: capture, encode, display enumeration,
//! refresh-rate matching, the clock, pointer and keyboard injection, the text
//! clipboard, system audio (ScreenCaptureKit → 20 ms PCM/Opus), the CLI prompts,
//! the device keystore (Keychain with the mode-0600 file fallback) and
//! `oyna-device`'s pairing/trust acceptor, so `oyna-host` serves a real viewer on
//! the wire, and the DNS-SD advertiser (`mdns.rs`) publishes the host on
//! `_oyna._tcp` through the system responder.
//!
//! `unsafe` lives only in `sys.rs` and the `ffi_*` modules; every other module
//! is safe Rust.
//!
//! # Threading
//!
//! Objective-C objects are not `Send`, so one capture thread owns the video
//! `SCStream` and the `VTCompressionSession`, and a second one owns the audio
//! `SCStream` and its Opus encoder. ScreenCaptureKit calls back on a serial
//! user-interactive queue per stream — the video queue feeds the encoder
//! directly, the audio queue feeds the PCM/Opus stage — and the engine thread
//! only sends commands (reconfigure, bitrate, frame rate, keyframe, stop) over
//! a channel.

pub mod annexb;

#[cfg(target_os = "macos")]
pub mod audio;
#[cfg(target_os = "macos")]
pub mod audio_output;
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
pub mod ffi_audio;
#[cfg(target_os = "macos")]
pub mod ffi_clipboard;
#[cfg(target_os = "macos")]
pub mod ffi_event;
#[cfg(target_os = "macos")]
pub mod ffi_host;
#[cfg(target_os = "macos")]
pub mod files;
#[cfg(target_os = "macos")]
pub mod input;
#[cfg(target_os = "macos")]
pub mod keystore;
#[cfg(target_os = "macos")]
pub mod mdns;
#[cfg(target_os = "macos")]
pub mod mock;
#[cfg(target_os = "macos")]
pub use oyna_host_engine::opus;
#[cfg(target_os = "macos")]
pub mod permissions;
#[cfg(target_os = "macos")]
pub mod power;
#[cfg(target_os = "macos")]
pub mod prompter;
#[cfg(target_os = "macos")]
mod sys;
#[cfg(target_os = "macos")]
pub mod testing;
#[cfg(target_os = "macos")]
pub mod timeline;
#[cfg(target_os = "macos")]
pub mod wake;

#[cfg(target_os = "macos")]
pub use audio::{MacAudioHandle, MacAudioSource};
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
#[cfg(target_os = "macos")]
pub use files::MacFileSinks;
#[cfg(target_os = "macos")]
pub use mdns::DnsSdAdvertiser;
#[cfg(target_os = "macos")]
pub use permissions::MacPermissions;
#[cfg(target_os = "macos")]
pub use power::MacPower;
#[cfg(target_os = "macos")]
pub use timeline::MediaTimeline;
#[cfg(target_os = "macos")]
pub use wake::MacWake;
