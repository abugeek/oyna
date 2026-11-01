//! The Rust Mac host CLI.
//!
//! Milestone M2 ships the three commands that exercise the capture and encode
//! backend without a wire protocol:
//!
//! - `--list-displays` prints what ScreenCaptureKit reports;
//! - `--encodetest` runs the real VideoToolbox path on a synthetic pattern, no
//!   Screen Recording grant needed;
//! - `--selftest` captures the display and writes an Annex-B file.
//!
//! Serving a viewer needs the input, clipboard, audio and advertiser backends
//! from M3/M4, so every other invocation explains that instead of starting a
//! host that would answer half a handshake.

#[cfg(target_os = "macos")]
mod mac;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    {
        mac::run()
    }
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("oyna-host (Rust engine) is macOS-only; use oyna-win-host on Windows");
        std::process::ExitCode::FAILURE
    }
}
