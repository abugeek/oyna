//! The macOS body of the CLI (see `main.rs` for the cross-platform entry).
//!
//! Every command the Swift host's CLI has that this build can serve is here:
//! the M2 backend probes, the device group (`--list-devices`,
//! `--revoke-device`) and — the reason this file exists — serving a viewer
//! through `oyna-host-engine` with this Mac's backends.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::Parser;
use oyna_device::HostAcceptor;
use oyna_host_engine::{EncodedFrame, FrameSink};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::displays;
use oyna_host_macos::keystore::{self, KeyStoreChoice};
use oyna_host_macos::mock::MockDisplaySource;
use oyna_host_macos::testing::{
    EncodeTestOptions, SelfTestOptions, run_encode_test, run_self_test,
};
use oyna_host_macos::{backend, ffi_host};

use crate::args::{Args, AuthMode};

/// Parses the command line and runs the selected command.
pub(super) fn run() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    let args = Args::parse();

    if args.list_displays {
        return report(list_displays());
    }
    if args.selftest {
        return report(run_selftest(&args).map_err(|error| format!("selftest failed: {error}")));
    }
    if args.encodetest {
        return report(
            run_encode_test_cmd(&args).map_err(|error| format!("encodetest failed: {error}")),
        );
    }
    if args.list_devices || args.revoke_device.is_some() {
        return report(with_device_store(&args, |runtime| {
            if let Some(name) = args.revoke_device.as_deref() {
                let device = keystore::revoke_device(runtime, name)?;
                println!("revoked {name} ({device})");
                return Ok(());
            }
            let devices = keystore::list_devices(runtime)?;
            if devices.is_empty() {
                println!("no trusted devices");
            }
            for device in devices {
                println!("{}", keystore::describe_device(&device));
            }
            Ok(())
        }));
    }
    match serve(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oyna-host: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn report(result: Result<(), String>) -> std::process::ExitCode {
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("oyna-host: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// `--list-displays`, in the Swift host's format.
fn list_displays() -> Result<(), String> {
    let displays = displays::list()?;
    if displays.is_empty() {
        println!("no displays found");
    }
    for display in &displays {
        let main = if display.main { " (main)" } else { "" };
        println!(
            "display {}: id={}{} {}x{} pt, {}x{} px",
            display.index,
            display.id,
            main,
            display.point_width,
            display.point_height,
            display.pixel_width,
            display.pixel_height
        );
    }
    Ok(())
}

/// Opens the device store for the commands that only read or revoke.
fn with_device_store<T>(
    args: &Args,
    body: impl FnOnce(&oyna_device::DeviceRuntime) -> Result<T, String>,
) -> Result<T, String> {
    let mode = args
        .auth_mode()
        .map_err(|error| format!("{error}\n\n{}", args_help_hint()))?;
    if mode != AuthMode::Device {
        return Err(format!(
            "--list-devices and --revoke-device need --device-dir (default {})",
            keystore::default_device_dir().display()
        ));
    }
    let directory = args.device_dir.clone().unwrap_or_default();
    let name = args.name.clone().unwrap_or_else(ffi_host::hostname);
    let (runtime, source) = keystore::open_runtime(&directory, &name, key_store_choice(args))?;
    tracing::info!(
        directory = %directory.display(),
        identity = %runtime.identity().device_id(),
        key = source.name(),
        "opened the device store"
    );
    body(&runtime)
}

/// Where the wrapping key comes from, from `--file-keystore`.
const fn key_store_choice(args: &Args) -> KeyStoreChoice {
    if args.file_keystore {
        KeyStoreChoice::File
    } else {
        KeyStoreChoice::Auto
    }
}

fn args_help_hint() -> &'static str {
    "run with --help for the full flag list"
}

fn output_path(args: &Args, codec: WireCodec, test: &str) -> PathBuf {
    args.out
        .clone()
        .unwrap_or_else(|| PathBuf::from(format!("oyna-{test}.{}", codec.file_extension())))
}

fn create_output(path: &std::path::Path) -> Result<BufWriter<File>, String> {
    let file =
        File::create(path).map_err(|error| format!("cannot write {}: {error}", path.display()))?;
    Ok(BufWriter::new(file))
}

/// Writes the self-test's raw Annex-B stream.
struct AnnexBSink {
    file: Mutex<BufWriter<File>>,
}

impl FrameSink for AnnexBSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        if let Ok(mut file) = self.file.lock()
            && let Err(error) = file.write_all(frame.data)
        {
            tracing::warn!(%error, "could not write the selftest file");
        }
    }
}

/// Writes the encode test's replay records: `[u32 len][u8 keyframe][Annex-B]`.
///
/// This is the format `--mock-stream` replays, so an `--encodetest` clip is
/// usable as a mock host stream.
struct ClipSink {
    file: Mutex<BufWriter<File>>,
}

impl FrameSink for ClipSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        if let Ok(mut file) = self.file.lock() {
            let length = u32::try_from(frame.data.len() + 1).unwrap_or(u32::MAX);
            let record = [
                &length.to_be_bytes()[..],
                &[u8::from(frame.keyframe)][..],
                frame.data,
            ]
            .concat();
            if let Err(error) = file.write_all(&record) {
                tracing::warn!(%error, "could not write the encodetest file");
            }
        }
    }
}

/// `--encodetest`: the real VideoToolbox path on a synthetic pattern.
fn run_encode_test_cmd(args: &Args) -> Result<(), String> {
    let codec = args.file_codec()?;
    let rate_control = args.rate_control()?;
    let path = output_path(args, codec, "encodetest");
    tracing::info!(
        codec = codec.label(),
        fps = args.fps,
        seconds = args.seconds,
        bitrate_kbps = args.bitrate,
        rate_control = ?rate_control,
        path = %path.display(),
        "encodetest"
    );
    let sink: Arc<dyn FrameSink> = Arc::new(ClipSink {
        file: Mutex::new(create_output(&path)?),
    });
    let options = EncodeTestOptions {
        width: if args.max_width > 0 {
            args.max_width
        } else {
            1280
        },
        height: if args.max_height > 0 {
            args.max_height
        } else {
            720
        },
        codec,
        fps: args.fps.max(1),
        seconds: args.seconds.max(0.1),
        bitrate_bps: args.bitrate.max(500) * 1000,
        rate_control,
        quality_factor: args.quality,
    };
    let report = run_encode_test(&options, sink)?;
    println!(
        "encodetest: encoded={} keyframes={} bytes={}",
        report.encoded, report.keyframes, report.bytes
    );
    println!("encodetest: wrote {}", path.display());
    Ok(())
}

/// `--selftest`: capture the display and write raw Annex-B.
fn run_selftest(args: &Args) -> Result<(), String> {
    let codec = args.file_codec()?;
    let rate_control = args.rate_control()?;
    let path = output_path(args, codec, "selftest");
    tracing::info!(
        codec = codec.label(),
        fps = args.fps,
        seconds = args.seconds,
        bitrate_kbps = args.bitrate,
        rate_control = ?rate_control,
        match_refresh = args.match_refresh,
        path = %path.display(),
        "selftest"
    );
    let sink: Arc<dyn FrameSink> = Arc::new(AnnexBSink {
        file: Mutex::new(create_output(&path)?),
    });
    let options = SelfTestOptions {
        monitor: args.monitor,
        max_width: args.max_width,
        max_height: args.max_height,
        fps: args.fps.max(1),
        bitrate_bps: args.bitrate.max(500) * 1000,
        codec,
        rate_control,
        quality_factor: args.quality,
        show_cursor: args.show_cursor,
        match_refresh: args.match_refresh,
        seconds: args.seconds.max(0.1),
    };
    let report = run_self_test(&options, sink)?;
    let seconds = args.seconds.max(0.1);
    // Frame and byte counts of a few hundred frames; the cast is exact enough
    // for a summary line.
    #[allow(clippy::cast_precision_loss)]
    let fps = report.encoded as f64 / seconds;
    #[allow(clippy::cast_precision_loss)]
    let kbps = (report.bytes as f64 * 8.0) / seconds / 1000.0;
    println!(
        "selftest: {}x{} captured={} encoded={} keyframes={} bytes={} fps={fps:.1} kbps={kbps:.0}",
        report.width,
        report.height,
        report.captured,
        report.encoded,
        report.keyframes,
        report.bytes
    );
    println!(
        "selftest: wrote {} — open it with VLC or QuickTime",
        path.display()
    );
    Ok(())
}

/// Serves viewers until the process is stopped.
fn serve(args: &Args) -> Result<(), String> {
    let auth = args.auth_mode()?;
    let instance_name = args.name.clone().unwrap_or_else(ffi_host::hostname);
    let codec = args.wire_codec()?;
    if args.match_refresh {
        tracing::warn!(
            "--match-refresh applies to --selftest; the engine has no display-selection hook yet"
        );
    }

    let display = match &args.mock_stream {
        Some(path) => {
            let mock = MockDisplaySource::load(path, codec.unwrap_or(WireCodec::H264), args.fps)?;
            tracing::warn!(
                path = %path.display(),
                frames = mock.frame_count(),
                "serving a mock stream: no screen is captured"
            );
            Arc::new(mock) as Arc<dyn oyna_host_engine::DisplaySource>
        }
        None => backend::real_display(args.show_cursor, args.quality),
    };
    let display = backend::limit_size(display, args.max_width, args.max_height);
    let display = backend::restrict_codec(display, codec);

    // The device store is opened before the listener so a broken identity is a
    // startup error, not a viewer that never gets past the TLS handshake.
    let device = match auth {
        AuthMode::Device => {
            let directory = args
                .device_dir
                .clone()
                .ok_or_else(|| "--device-dir is missing".to_owned())?;
            let (runtime, source) =
                keystore::open_runtime(&directory, &instance_name, key_store_choice(args))?;
            tracing::info!(
                directory = %directory.display(),
                identity = %runtime.identity().device_id(),
                key = source.name(),
                "device TLS enabled"
            );
            let acceptor = Arc::new(HostAcceptor::new(
                Arc::new(runtime),
                None,
                Arc::new(oyna_host_macos::prompter::CliPrompter::new(
                    args.prompt_switches(),
                )),
            ));
            if args.pair_device {
                acceptor.open_pairing_offer();
                tracing::info!("pairing offer open for two minutes; pair the new device now");
            }
            Some(acceptor)
        }
        AuthMode::PinnedCode | AuthMode::Plain => None,
    };

    let config = args.engine_config(device, instance_name)?;
    let backends = backend::mac_backends(
        display,
        backend::real_input(args.monitor),
        args.prompt_switches(),
    );

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| format!("tokio runtime: {error}"))?;
    runtime.block_on(async move {
        oyna_host_engine::run(config, backends)
            .await
            .map_err(|error| format!("host stopped: {error}"))
    })
}
