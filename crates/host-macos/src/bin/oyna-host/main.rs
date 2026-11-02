//! The Rust Mac host CLI.
//!
//! Commands:
//!
//! - `--list-displays` prints what ScreenCaptureKit reports;
//! - `--encodetest` runs the real VideoToolbox path on a synthetic pattern, no
//!   Screen Recording grant needed;
//! - `--selftest` captures the display and writes an Annex-B file;
//! - `--list-devices` / `--revoke-device` manage the trusted-device group in
//!   `--device-dir`;
//! - anything else with `--port` serves viewers through `oyna-host-engine` over
//!   device TLS (`--device-dir`, the default) or the pinned-code identity
//!   (`--pairing-key-file`). There is no plaintext serving path except
//!   `--allow-plaintext-loopback` with a `--mock-stream` on 127.0.0.1;
//! - `--mock-stream PATH` serves a clip from `--encodetest` instead of a display.

// A binary crate's items are unreachable by definition; the lint would flag
// every public flag and helper in `args`.
#![allow(unreachable_pub)]

#[cfg(target_os = "macos")]
mod args;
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
