//! The macOS body of the CLI (see `main.rs` for the cross-platform entry).

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::Mutex;

use clap::Parser;
use oyna_host_engine::{EncodedFrame, FrameSink};
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::testing::{
    EncodeTestOptions, SelfTestOptions, run_encode_test, run_self_test,
};
use oyna_host_macos::{RateControl, displays};

/// Low-latency macOS screen streaming host (Rust engine).
///
/// The bools are independent command-line switches, not one state machine.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Parser)]
#[command(name = "oyna-host", version, about, max_term_width = 100)]
struct Args {
    /// TCP port to listen on.
    #[arg(long, default_value_t = 5901)]
    port: u16,
    /// Maximum capture/encode frame rate.
    #[arg(long, default_value_t = 144)]
    fps: u32,
    /// Bitrate ceiling in kbps.
    #[arg(long, default_value_t = 20_000)]
    bitrate: u32,
    /// Codec: auto, h264, or hevc.
    #[arg(long, default_value = "auto")]
    codec: String,
    /// Rate control: quality (default) or vbr.
    #[arg(long = "rc", default_value = "quality")]
    rate_control: String,
    /// Constant-quality target, 0.5 to 0.95.
    #[arg(long, default_value_t = 0.72)]
    quality: f64,
    /// Clamp the streamed width (default: native display).
    #[arg(long = "max-width", default_value_t = 0)]
    max_width: u32,
    /// Clamp the streamed height (default: native display).
    #[arg(long = "max-height", default_value_t = 0)]
    max_height: u32,
    /// Raise the display refresh rate to the requested frame rate. Off by
    /// default until the engine's display-selection hook exists (M3/M5).
    #[arg(long = "match-refresh", default_value_t = false)]
    match_refresh: bool,
    /// Draw the pointer into the captured frames.
    #[arg(long = "show-cursor", default_value_t = false)]
    show_cursor: bool,
    /// Display index: 0 is the main display, n is the nth listed display.
    #[arg(long, default_value_t = 0)]
    monitor: usize,
    /// Print available displays and exit.
    #[arg(long = "list-displays", default_value_t = false)]
    list_displays: bool,
    /// Capture and encode for --seconds, writing an Annex-B file.
    #[arg(long, default_value_t = false)]
    selftest: bool,
    /// Encode a synthetic pattern (no capture permission needed) and write a
    /// replayable clip.
    #[arg(long, default_value_t = false)]
    encodetest: bool,
    /// Duration in seconds for --selftest and --encodetest.
    #[arg(long, default_value_t = 5.0)]
    seconds: f64,
    /// Output file (default oyna-{selftest,encodetest}.{h264,h265}).
    #[arg(long)]
    out: Option<PathBuf>,
}

/// Parses the command line and runs the selected command.
pub(super) fn run() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    let args = Args::parse();

    if args.list_displays {
        return match list_displays() {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("oyna-host: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    if args.selftest {
        return report(run_selftest(&args).map_err(|error| format!("selftest failed: {error}")));
    }
    if args.encodetest {
        return report(
            run_encode_test_cmd(&args).map_err(|error| format!("encodetest failed: {error}")),
        );
    }

    eprintln!(
        "oyna-host: this build carries the M2 capture/encode backend only.\n\
         Use --list-displays, --encodetest or --selftest; serving a viewer needs the\n\
         input, clipboard, audio and mDNS backends from plan milestones M3 and M4."
    );
    std::process::ExitCode::from(2)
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

/// The wire codec a `--codec` value selects; `auto` means H.264 for these
/// commands, exactly like the Swift host's `options.codec ?? .h264`.
fn wire_codec(name: &str) -> Result<WireCodec, String> {
    match name.to_ascii_lowercase().as_str() {
        "auto" | "h264" | "h.264" | "avc" => Ok(WireCodec::H264),
        "hevc" | "h265" | "h.265" => Ok(WireCodec::Hevc),
        other => Err(format!("invalid codec: {other} (use auto, h264 or hevc)")),
    }
}

fn rate_control(name: &str) -> Result<RateControl, String> {
    match name.to_ascii_lowercase().as_str() {
        "quality" => Ok(RateControl::Quality),
        "vbr" => Ok(RateControl::Vbr),
        other => Err(format!(
            "invalid rate control: {other} (use quality or vbr)"
        )),
    }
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
    let codec = wire_codec(&args.codec)?;
    let rate_control = rate_control(&args.rate_control)?;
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
    let sink: std::sync::Arc<dyn FrameSink> = std::sync::Arc::new(ClipSink {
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
    let codec = wire_codec(&args.codec)?;
    let rate_control = rate_control(&args.rate_control)?;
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
    let sink: std::sync::Arc<dyn FrameSink> = std::sync::Arc::new(AnnexBSink {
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
