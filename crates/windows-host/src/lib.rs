//! Oyna Windows NVENC game host library.
#![allow(unreachable_pub)]
#![allow(clippy::cast_precision_loss)]

#[cfg(target_os = "windows")]
pub mod audio;
pub mod audio_output;
#[cfg(target_os = "windows")]
pub mod backend;
#[cfg(target_os = "windows")]
pub mod capture;
#[cfg(target_os = "windows")]
pub mod clipboard;
#[cfg(target_os = "windows")]
pub mod clipboard_picture;
#[cfg(target_os = "windows")]
pub mod consent;
#[cfg(target_os = "windows")]
pub mod cursor;
#[cfg(target_os = "windows")]
pub mod device;
#[cfg(target_os = "windows")]
pub mod files;
#[cfg(target_os = "windows")]
pub mod fullscreen;
#[cfg(target_os = "windows")]
pub mod gamepad;
#[cfg(target_os = "windows")]
pub mod host;
pub mod match_screen;
pub mod matched_session;
#[cfg(target_os = "windows")]
pub use oyna_host_engine::opus;
#[cfg(target_os = "windows")]
pub mod pause;
#[cfg(target_os = "windows")]
pub mod shm_ring;
pub mod topology;
pub mod virtual_display;
pub mod wake;
#[cfg(target_os = "windows")]
pub mod wmf;

#[cfg(target_os = "windows")]
pub use host::{
    HostArgs, cast_to, cast_to_observer, cast_to_observer_with_shutdown, cast_to_with_shutdown,
    run, run_with_shutdown, run_with_shutdown_observer, run_with_shutdown_observer_and_coordinator,
};
pub use wake::WindowsWake;

#[derive(Debug, Clone)]
pub struct WgcWorkerArgs {
    pub monitor: usize,
    pub fps: u32,
    pub codec: u8,
    pub bitrate_bps: u32,
    pub width: u32,
    pub height: u32,
    pub epoch_us: u64,
    pub worker_port: u16,
    pub worker_shm: Option<String>,
    pub encode_quality: bool,
}

pub fn parse_wgc_worker_args() -> Option<WgcWorkerArgs> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    if !arguments.iter().any(|argument| argument == "--wgc-worker") {
        return None;
    }
    let mut args = WgcWorkerArgs {
        monitor: 1,
        fps: 60,
        codec: 1,
        bitrate_bps: 20_000_000,
        width: 1920,
        height: 1080,
        epoch_us: 0,
        worker_port: 0,
        worker_shm: None,
        encode_quality: false,
    };
    let mut iter = arguments.into_iter();
    while let Some(argument) = iter.next() {
        let mut value = || iter.next();
        match argument.as_str() {
            "--monitor" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.monitor = parsed;
                }
            }
            "--fps" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.fps = parsed;
                }
            }
            "--codec" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.codec = parsed;
                }
            }
            "--bitrate-bps" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.bitrate_bps = parsed;
                }
            }
            "--width" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.width = parsed;
                }
            }
            "--height" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.height = parsed;
                }
            }
            "--epoch-us" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.epoch_us = parsed;
                }
            }
            "--worker-port" => {
                if let Some(parsed) = value().and_then(|item| item.parse().ok()) {
                    args.worker_port = parsed;
                }
            }
            "--worker-shm" => {
                if let Some(name) = value() {
                    args.worker_shm = Some(name);
                }
            }
            "--encode-quality" => args.encode_quality = true,
            "--no-encode-quality" => args.encode_quality = false,
            _ => {}
        }
    }
    Some(args)
}
