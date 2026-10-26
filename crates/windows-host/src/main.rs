//! OrchardPane Windows NVENC game host.
//!
//! Run `orchardpane-win-host --port 5901 --fps 120 --bitrate 80000`, then
//! connect from the OrchardPane viewer with `Transport: UDP OPV2`.

#![allow(unreachable_pub)]
#![allow(clippy::cast_precision_loss)]

#[cfg(target_os = "windows")]
mod audio;
mod av1;
#[cfg(target_os = "windows")]
mod capture;
#[cfg(target_os = "windows")]
mod clipboard;
#[cfg(target_os = "windows")]
mod consent;
#[cfg(target_os = "windows")]
mod host;
#[cfg(target_os = "windows")]
mod opus;
mod protocol;

use std::env;
use std::error::Error;

#[cfg(target_os = "windows")]
use host::HostArgs;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("orchardpane-win-host is Windows-only");
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .init();
        if let Some(args) = parse_wgc_worker_args() {
            capture::run_wgc_worker(
                args.monitor,
                args.fps,
                args.codec,
                args.bitrate_bps,
                args.width,
                args.height,
                args.epoch_us,
                args.worker_port,
                args.encode_quality,
            )
            .map_err(std::io::Error::other)?;
            return Ok(());
        }
        let args = parse_args();
        host::run(args).await.map_err(std::io::Error::other)?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
struct WgcWorkerArgs {
    monitor: usize,
    fps: u32,
    codec: u8,
    bitrate_bps: u32,
    width: u32,
    height: u32,
    epoch_us: u64,
    worker_port: u16,
    encode_quality: bool,
}

/// The WGC backend is started as `orchardpane-win-host --wgc-worker ...`.
/// Parsing is deliberately separate from the normal host flags so a worker can
/// never accidentally bind the TCP listener.
#[cfg(target_os = "windows")]
fn parse_wgc_worker_args() -> Option<WgcWorkerArgs> {
    let arguments: Vec<String> = env::args().skip(1).collect();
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
            "--encode-quality" => args.encode_quality = true,
            "--no-encode-quality" => args.encode_quality = false,
            _ => {}
        }
    }
    Some(args)
}

#[cfg(target_os = "windows")]
fn parse_args() -> HostArgs {
    let mut args = HostArgs::default();
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--port" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.port = value;
                }
            }
            "--fps" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.fps = value;
                }
            }
            "--bitrate" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.bitrate_kbps = value;
                }
            }
            "--monitor" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.monitor = value;
                }
            }
            "--no-opus" => {
                args.opus = false;
            }
            "--audio-bitrate" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.audio_bitrate_kbps = value;
                }
            }
            "--audio-redundancy" => {
                if let Some(value) = iter.next().and_then(|value| value.parse().ok()) {
                    args.audio_redundancy = value;
                }
            }
            "--max-viewers" => {
                if let Some(value) = iter.next().and_then(|value| value.parse::<usize>().ok()) {
                    args.max_viewers = value.clamp(1, 8);
                }
            }
            "--require-consent" => {
                args.require_consent = true;
            }
            "--view-only" => {
                args.view_only = true;
            }
            "--log-input" => {
                args.log_input = true;
            }
            "--encode-quality" => {
                args.encode_quality = true;
            }
            "--bind" => {
                if let Some(value) = iter.next() {
                    args.bind = value;
                }
            }
            "--pairing-key-file" => {
                if let Some(value) = iter.next() {
                    args.pairing_key_file = Some(value);
                }
            }
            "--help" | "-h" => {
                println!(
                    "orchardpane-win-host\n  --port <port>       default 5901\n  --fps <fps>         default 120\n  --bitrate <kbps>    default 80000\n  --monitor <index>   default 1 (primary)\n  --bind <addr>       default 0.0.0.0\n  --pairing-key-file <path>\n                      enable pinned TLS 1.3 + OPA1 pairing;\n                      create the private identity beside this file if absent\n  --no-opus           offer only PCM audio\n  --audio-bitrate <kbps>\n                      Opus bitrate in kbps (default 192)\n  --audio-redundancy <count>\n                      copies of previous frames per audio datagram (default 0)\n  --max-viewers <n>   simultaneous viewers, one NVENC session each (default 4, max 8)\n  --require-consent   ask at this PC before serving each viewer\n  --view-only         viewers can watch but not control\n  --log-input         log injected input for diagnostics\n  --encode-quality    P6 + high-quality tuning, VBR (better text detail)"
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument: {other}"),
        }
    }
    args
}
