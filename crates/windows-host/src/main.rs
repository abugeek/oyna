//! Oyna Windows NVENC game host.
//!
//! Run `oyna-win-host --port 5901 --fps 120 --bitrate 80000`, then
//! connect from the Oyna viewer with `Transport: UDP OYN2`.

#![allow(unreachable_pub)]
#![allow(clippy::cast_precision_loss)]

#[cfg(target_os = "windows")]
use std::env;
use std::error::Error;

#[cfg(target_os = "windows")]
use oyna_windows_host::{HostArgs, capture, host, parse_wgc_worker_args};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("oyna-win-host is Windows-only");
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    {
        // RUST_LOG wins when set (e.g. `RUST_LOG=debug` for pairing
        // diagnostics on the rig); the default stays at INFO. Without
        // `env-filter` the subscriber could not read the variable at all.
        let filter = tracing_subscriber::EnvFilter::try_from_default_env()
            .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
        tracing_subscriber::fmt().with_env_filter(filter).init();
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
                args.worker_shm.as_deref(),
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
    let mut device_dir: Option<String> = None;
    let mut allow_pairing = false;
    let mut pair_typed = false;
    let mut plaintext_loopback = false;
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
            "--device-dir" => {
                device_dir = iter.next();
            }
            "--allow-pairing" => {
                allow_pairing = true;
            }
            "--pair-typed" => {
                pair_typed = true;
            }
            "--allow-plaintext-loopback" => {
                plaintext_loopback = true;
            }
            "--headless" => {
                args.headless = true;
            }
            "--match-screen" => {
                // `<width>x<height>@<hz>`, e.g. `2732x2048@120`.
                if let Some(mode) = iter
                    .next()
                    .and_then(|value| oyna_windows_host::match_screen::parse_mode(&value))
                {
                    args.match_screen = oyna_windows_host::host::MatchScreenRequest::Mode(mode);
                }
            }
            "--match-viewer" => {
                // Match whatever the viewer's screen turns out to be.
                args.match_screen = oyna_windows_host::host::MatchScreenRequest::Viewer;
            }
            "--match-confirmed" => {
                args.match_confirmed = true;
            }
            "--help" | "-h" => {
                println!(
                    "oyna-win-host\n  --port <port>       default 5901\n  --fps <fps>         default 120\n  --bitrate <kbps>    default 80000\n  --monitor <index>   default 1 (primary)\n  --bind <addr>       default 0.0.0.0\n  --allow-plaintext-loopback  test/rig only: serve without TLS\n                      (needs --bind 127.0.0.1; never for a real desktop)\n  --pairing-key-file <path>\n                      enable pinned TLS 1.3 + OPA1 pairing;\n                      create the private identity beside this file if absent\n  --device-dir <path> keep this host's device identity and trusted devices here;\n                      viewers pair by comparing a code, no pairing code needed\n                      (default %LOCALAPPDATA%\\\\OynaData\\\\device; a host\n                      never serves plaintext, even with no identity flags)\n  --allow-pairing     let a new device pair for the first two minutes\n  --pair-typed        show the code and wait for the other device to type it\n  --headless          no screen at this PC: send one-off requests to the owner's\n                      trusted devices for a signed approval\n  --no-opus           offer only PCM audio\n  --audio-bitrate <kbps>\n                      Opus bitrate in kbps (default 128)\n  --audio-redundancy <count>\n                      copies of previous frames per audio datagram (default 0)\n  --max-viewers <n>   simultaneous viewers, one NVENC session each (default 4, max 8)\n  --require-consent   ask at this PC before serving each viewer\n  --view-only         viewers can watch but not control\n  --log-input         log injected input for diagnostics\n  --encode-quality    P6 + high-quality tuning, VBR (better text detail)"
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument: {other}"),
        }
    }
    if plaintext_loopback {
        if device_dir.is_some() || args.pairing_key_file.is_some() {
            eprintln!(
                "--allow-plaintext-loopback cannot be combined with --device-dir or \
                 --pairing-key-file"
            );
            std::process::exit(1);
        }
        if !matches!(
            args.bind.as_str(),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        ) {
            eprintln!(
                "--allow-plaintext-loopback needs --bind 127.0.0.1; a plaintext listener must \
                 never be reachable from the network"
            );
            std::process::exit(1);
        }
        eprintln!("serving WITHOUT TLS on {}: test/rig only", args.bind);
        return args;
    }

    // Secure by default (plan 13 SEC2): with no identity flags the host still
    // opens a device identity, so it never serves a plaintext session.
    let dir = device_dir.map_or_else(default_device_dir, std::path::PathBuf::from);
    let name = env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    match oyna_windows_host::device::build_acceptor(
        &dir,
        args.pairing_key_file.as_deref().map(std::path::Path::new),
        &name,
        pair_typed,
    ) {
        Ok(acceptor) => {
            if allow_pairing {
                acceptor.open_pairing_offer();
            }
            args.approvals = Some(std::sync::Arc::new(oyna_device::ApprovalHub::new(
                std::sync::Arc::clone(acceptor.runtime()),
            )));
            args.device = Some(acceptor);
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
    args
}

/// The identity directory used when `--device-dir` is not given.
///
/// `%LOCALAPPDATA%\OynaData\device` is per-user and writable without
/// elevation; `DeviceRuntime::open_windows` seals it with DPAPI.
#[cfg(target_os = "windows")]
fn default_device_dir() -> std::path::PathBuf {
    env::var_os("LOCALAPPDATA")
        .map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from)
        .join("OynaData")
        .join("device")
}
