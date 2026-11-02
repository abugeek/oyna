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
use oyna_host_engine::{AudioSource, DisplaySource, EncodedFrame, FrameSink};
use oyna_host_macos::MediaTimeline;
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::displays;
use oyna_host_macos::keystore::{self, KeyStoreChoice};
use oyna_host_macos::mock::{MockAudioSource, MockDisplaySource};
use oyna_host_macos::testing::{
    AudioTestOptions, EncodeTestOptions, SelfTestOptions, run_audio_test, run_encode_test,
    run_self_test,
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
    if args.audiotest {
        return report(
            run_audio_test_cmd(&args).map_err(|error| format!("audiotest failed: {error}")),
        );
    }
    if args.list_devices
        || args.revoke_device.is_some()
        || args.print_public_key
        || args.list_device_keys
        || args.trust_key.is_some()
    {
        return report(with_device_store(&args, |runtime| {
            if let Some(name) = args.revoke_device.as_deref() {
                let device = keystore::revoke_device(runtime, name)?;
                println!("revoked {name} ({device})");
                return Ok(());
            }
            if args.print_public_key {
                println!("{}", hex(runtime.identity().public_key()));
                return Ok(());
            }
            if args.list_device_keys {
                for device in keystore::list_devices(runtime)? {
                    println!(
                        "{}\t{:?}\t{}",
                        device.name,
                        device.platform,
                        hex(&device.public_key)
                    );
                }
                return Ok(());
            }
            if let Some(value) = args.trust_key.as_deref() {
                let key = decode_hex(value)?;
                runtime
                    .add_local_sibling(key, "Oyna viewer (bootstrap)", oyna_core::Platform::Windows)
                    .map_err(|error| format!("could not trust the key: {error}"))?;
                println!("trusted {}", hex(&key));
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

/// Lowercase hex, for keys printed by the CLI.
fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// Parses exactly 32 bytes of lowercase or uppercase hex.
fn decode_hex(text: &str) -> Result<[u8; 32], String> {
    let text = text.trim();
    if text.len() != 64 {
        return Err(format!(
            "a device key is 64 hex characters, got {}",
            text.len()
        ));
    }
    let mut key = [0u8; 32];
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let pair = std::str::from_utf8(pair).map_err(|_| "a device key must be hex".to_owned())?;
        key[index] = u8::from_str_radix(pair, 16)
            .map_err(|_| format!("invalid hex in device key: {pair}"))?;
    }
    Ok(key)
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
        return Err("--list-devices and --revoke-device need a device identity".to_owned());
    }
    let directory = args.effective_device_dir();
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
        match_refresh = args.match_refresh_enabled(),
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
        match_refresh: args.match_refresh_enabled(),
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

/// `--audiotest`: the real ScreenCaptureKit audio path, counted.
fn run_audio_test_cmd(args: &Args) -> Result<(), String> {
    tracing::info!(
        seconds = args.seconds,
        bitrate_kbps = args.audio_bitrate,
        opus = !args.no_opus,
        monitor = args.monitor,
        "audiotest"
    );
    let report = run_audio_test(&AudioTestOptions {
        display_index: args.monitor,
        seconds: args.seconds.max(0.1),
        bitrate_bps: i32::try_from(args.audio_bitrate.saturating_mul(1_000))
            .unwrap_or(oyna_host_macos::opus::DEFAULT_BITRATE_BPS),
        opus: !args.no_opus,
    })?;
    // Byte counts and seconds in a one-line summary; f64 is what `println`
    // formats and the precision is immaterial at these magnitudes.
    #[allow(clippy::cast_precision_loss)]
    let kbps = if report.seconds > 0.0 {
        report.bytes as f64 * 8.0 / report.seconds / 1000.0
    } else {
        0.0
    };
    println!(
        "audiotest: frames={} bytes={} silent={} seconds={:.2} kbps={kbps:.0}",
        report.frames, report.bytes, report.silent, report.seconds
    );
    if report.frames == 0 {
        return Err("no audio frames were captured".to_owned());
    }
    Ok(())
}

/// Serves viewers until the process is stopped.
fn serve(args: &Args) -> Result<(), String> {
    let auth = args.auth_mode()?;
    let instance_name = args.name.clone().unwrap_or_else(ffi_host::hostname);
    let codec = args.wire_codec()?;

    // Audio and video must share one media timeline, so the two real backends
    // are built together; a replayed clip has no encoder to fix the origin
    // either, so its tone starts from the replay's own zero instead.
    let (display, audio): (Arc<dyn DisplaySource>, Option<Arc<dyn AudioSource>>) =
        if let Some(path) = &args.mock_stream {
            let mock = MockDisplaySource::load(path, codec.unwrap_or(WireCodec::H264), args.fps)?;
            tracing::warn!(
                path = %path.display(),
                frames = mock.frame_count(),
                "serving a mock stream: no screen is captured, audio is a synthetic tone"
            );
            let audio: Option<Arc<dyn AudioSource>> = if args.no_audio {
                None
            } else {
                Some(Arc::new(MockAudioSource::new(MediaTimeline::with_base(0))))
            };
            (Arc::new(mock), audio)
        } else {
            let (display, audio) = backend::real_media(
                args.show_cursor,
                args.quality,
                args.monitor,
                args.match_refresh_enabled(),
            );
            (display, (!args.no_audio).then_some(audio))
        };

    let display = backend::limit_size(display, args.max_width, args.max_height);
    let display = backend::restrict_codec(display, codec);

    // The device store is opened before the listener so a broken identity is a
    // startup error, not a viewer that never gets past the TLS handshake.
    let device = match auth {
        AuthMode::Device => {
            let directory = args.effective_device_dir();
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
        AuthMode::PinnedCode => None,
        AuthMode::MockPlaintext => {
            tracing::warn!(
                bind = %args.bind,
                "serving a mock clip WITHOUT TLS on loopback: test/rig only"
            );
            None
        }
    };

    let config = args.engine_config(device, instance_name)?;
    let backends = backend::mac_backends_with_audio(
        display,
        backend::real_input(args.monitor),
        audio,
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
