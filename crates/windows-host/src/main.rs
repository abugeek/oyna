//! OrchardPane Windows NVENC game host.
//!
//! Run `orchardpane-win-host --port 5901 --fps 120 --bitrate 80000`, then
//! connect from the OrchardPane viewer with `Transport: UDP OPV2`.

#[cfg(target_os = "windows")]
use std::env;
use std::error::Error;

#[cfg(target_os = "windows")]
use orchardpane_windows_host::{HostArgs, capture, host, parse_wgc_worker_args};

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
            "--latency-sample" => {
                if let Some(value) = iter.next().and_then(|value| value.parse::<u32>().ok()) {
                    args.latency_sample = value.clamp(1, 600);
                }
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
                    "orchardpane-win-host\n  --port <port>       default 5901\n  --fps <fps>         default 120\n  --bitrate <kbps>    default 80000\n  --monitor <index>   default 1 (primary)\n  --bind <addr>       default 0.0.0.0\n  --pairing-key-file <path>\n                      enable pinned TLS 1.3 + OPA1 pairing;\n                      create the private identity beside this file if absent\n  --no-opus           offer only PCM audio\n  --audio-bitrate <kbps>\n                      Opus bitrate in kbps (default 192)\n  --audio-redundancy <count>\n                      copies of previous frames per audio datagram (default 0)\n  --max-viewers <n>   simultaneous viewers, one NVENC session each (default 4, max 8)\n  --require-consent   ask at this PC before serving each viewer\n  --view-only         viewers can watch but not control\n  --log-input         log injected input for diagnostics\n  --encode-quality    P6 + high-quality tuning, VBR (better text detail)\n  --latency-sample <n> trace one frame in n and log host latency per second (default 60)"
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument: {other}"),
        }
    }
    args
}
