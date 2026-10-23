//! OrchardPane Windows NVENC game host.
//!
//! Run `orchardpane-win-host --port 5901 --fps 120 --bitrate 80000`, then
//! connect from the OrchardPane viewer with `Transport: UDP OPV2`.

#![allow(unreachable_pub)]
#![allow(clippy::cast_precision_loss)]

#[cfg(target_os = "windows")]
mod audio;
#[cfg(target_os = "windows")]
mod capture;
#[cfg(target_os = "windows")]
mod clipboard;
#[cfg(target_os = "windows")]
mod host;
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
            "--log-input" => {
                args.log_input = true;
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
                    "orchardpane-win-host\n  --port <port>       default 5901\n  --fps <fps>         default 120\n  --bitrate <kbps>    default 80000\n  --monitor <index>   default 1 (primary)\n  --bind <addr>       default 0.0.0.0\n  --pairing-key-file <path>\n                      enable pinned TLS 1.3 + OPA1 pairing;\n                      create the private identity beside this file if absent\n  --log-input         log injected input for diagnostics"
                );
                std::process::exit(0);
            }
            other => eprintln!("ignoring unknown argument: {other}"),
        }
    }
    args
}
