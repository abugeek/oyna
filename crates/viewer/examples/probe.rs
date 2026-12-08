//! A headless viewer probe: connect, print what arrives, disconnect.
//!
//! This is the crate's rig tool. It runs the same session loop a WinUI or Tauri
//! shell drives, with no decoder and no window, so it answers "does this host
//! serve the Rust viewer?" on a locked screen or over SSH.
//!
//! ```text
//! cargo run -p oyna-viewer --example probe -- --address 127.0.0.1:5901
//! cargo run -p oyna-viewer --example probe -- --address mac-mini:5901 --udp --seconds 5
//! cargo run -p oyna-viewer --example probe -- --address 127.0.0.1:5901 --pinned "$(cat pairing.key)"
//! ```
//!
//! Pair a host that requires a long code with
//! `oyna-host --pairing-key-file /tmp/pairing.key`, then pass the file's
//! contents to `--pinned`. Trusted-device (identity) sessions need a key store
//! the platform supplies, so they are not a probe option; the crate's
//! `tests/device_tls.rs` covers them with two in-memory identities.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_transport::codec::{Codec, CodecSet};
use oyna_viewer::{
    AccessUnit, AudioPacket, CloseReason, CodecRequest, ConnectRequest, HostFeatures,
    MediaTransport, PointerEvent, SessionSink, StreamInfo, ViewerRuntime,
};
use serde::Serialize;

const USAGE: &str = "\
usage: probe --address HOST:PORT [options]

options:
  --udp                 ask for OYN2 UDP video instead of OYN1 TCP
  --codec NAME          h264 (default), hevc, av1, or auto (offer all three)
  --width N             requested width in pixels (default 1280)
  --height N            requested height in pixels (default 720)
  --fps N               requested frame rate (default 60)
  --bitrate KBPS        requested bitrate ceiling (default 8000)
  --seconds N           how long to watch before closing (default 3)
  --pinned CODE         long pairing code instead of a plain connection
  --pinned-file PATH    file containing a long pairing code
  --dump PATH           write received access units (Annex-B) to PATH
  --audio               switch host audio on after connect
  --send-input          send periodic pointer sweeps and a Shift key tap
  --json                emit a JSON_RESULT summary line at exit
  --help                print this text
";

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug)]
struct Options {
    address: String,
    udp: bool,
    codec: CodecRequest,
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    seconds: u64,
    pinned: Option<String>,
    pinned_file: Option<String>,
    dump: Option<String>,
    audio: bool,
    send_input: bool,
    json: bool,
}

fn next_value(
    args: &mut impl Iterator<Item = String>,
    flag: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    args.next()
        .ok_or_else(|| format!("{flag} needs a value").into())
}

fn parse(
    mut args: impl Iterator<Item = String>,
) -> Result<Option<Options>, Box<dyn std::error::Error>> {
    let mut options = Options {
        address: String::new(),
        udp: false,
        codec: CodecRequest::Single(Codec::H264),
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8_000,
        seconds: 3,
        pinned: None,
        pinned_file: None,
        dump: None,
        audio: false,
        send_input: false,
        json: false,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "--address" => options.address = next_value(&mut args, "--address")?,
            "--udp" => options.udp = true,
            "--audio" => options.audio = true,
            "--send-input" => options.send_input = true,
            "--json" => options.json = true,
            "--width" => options.width = next_value(&mut args, "--width")?.parse()?,
            "--height" => options.height = next_value(&mut args, "--height")?.parse()?,
            "--fps" => options.fps = next_value(&mut args, "--fps")?.parse()?,
            "--bitrate" => options.bitrate_kbps = next_value(&mut args, "--bitrate")?.parse()?,
            "--seconds" => options.seconds = next_value(&mut args, "--seconds")?.parse()?,
            "--pinned" => options.pinned = Some(next_value(&mut args, "--pinned")?),
            "--pinned-file" => options.pinned_file = Some(next_value(&mut args, "--pinned-file")?),
            "--dump" => options.dump = Some(next_value(&mut args, "--dump")?),
            "--codec" => {
                let name = next_value(&mut args, "--codec")?;
                options.codec = match name.as_str() {
                    "h264" => CodecRequest::Single(Codec::H264),
                    "hevc" => CodecRequest::Single(Codec::Hevc),
                    "av1" => CodecRequest::Single(Codec::Av1),
                    "auto" => CodecRequest::Offer(CodecSet::ALL),
                    other => return Err(format!("unknown codec {other}").into()),
                };
            }
            other => return Err(format!("unknown argument {other}\n\n{USAGE}").into()),
        }
    }
    if options.address.is_empty() {
        return Err(format!("--address is required\n\n{USAGE}").into());
    }
    Ok(Some(options))
}

fn hex_prefix(data: &[u8], count: usize) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(count * 2);
    for byte in data.iter().take(count) {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[derive(Debug, Default)]
struct Seen {
    frames: u64,
    keyframes: u64,
    first_keyframe: Option<(usize, String)>,
    first_pts: Option<u64>,
    last_pts: u64,
    audio: u64,
    first_audio: Option<String>,
    transport: Option<String>,
    codec: Option<String>,
    width: u16,
    height: u16,
    info_fps: u16,
    closed_reason: Option<String>,
}

#[derive(Serialize)]
struct ProbeJsonResult {
    connect_ms: u64,
    transport: String,
    codec: String,
    width: u16,
    height: u16,
    target_fps: u16,
    frames: u64,
    keyframes: u64,
    fps: f64,
    bytes: u64,
    audio_frames: u64,
    rtt_ms: f64,
    rtt_p95_ms: f64,
    encode_ms: f64,
    transit_ms: f64,
    input_sent: u64,
    closed_reason: Option<String>,
}

struct Probe {
    seen: Mutex<Seen>,
    bytes: AtomicU64,
    dump: Mutex<Option<std::fs::File>>,
}

impl Probe {
    fn new(dump: Option<String>) -> Result<Self, Box<dyn std::error::Error>> {
        let file = match dump {
            Some(path) => Some(std::fs::File::create(path)?),
            None => None,
        };
        Ok(Self {
            seen: Mutex::new(Seen::default()),
            bytes: AtomicU64::new(0),
            dump: Mutex::new(file),
        })
    }

    fn report(&self) -> String {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        format!(
            "video frames={} keyframes={} bytes={} pts={:?}..{} audio={} firstAudio={:?} firstKeyframe={:?}",
            seen.frames,
            seen.keyframes,
            self.bytes.load(Ordering::Relaxed),
            seen.first_pts,
            seen.last_pts,
            seen.audio,
            seen.first_audio,
            seen.first_keyframe
        )
    }

    fn json_result(
        &self,
        connect_ms: u64,
        elapsed: Duration,
        metrics: &oyna_viewer::StreamMetricsSnapshot,
        input_sent: u64,
    ) -> Result<String, serde_json::Error> {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let secs = elapsed.as_secs_f64().max(0.001);
        let frames_u32 = u32::try_from(seen.frames).unwrap_or(u32::MAX);
        let fps = f64::from(frames_u32) / secs;
        let payload = ProbeJsonResult {
            connect_ms,
            transport: seen
                .transport
                .clone()
                .unwrap_or_else(|| "unknown".to_owned()),
            codec: seen.codec.clone().unwrap_or_else(|| "unknown".to_owned()),
            width: seen.width,
            height: seen.height,
            target_fps: seen.info_fps,
            frames: seen.frames,
            keyframes: seen.keyframes,
            fps,
            bytes: self.bytes.load(Ordering::Relaxed),
            audio_frames: seen.audio,
            rtt_ms: metrics.rtt_ms,
            rtt_p95_ms: metrics.rtt_p95_ms,
            encode_ms: metrics.encode_ms,
            transit_ms: metrics.transit_ms,
            input_sent,
            closed_reason: seen.closed_reason.clone(),
        };
        serde_json::to_string(&payload)
    }
}

impl SessionSink for Probe {
    fn on_info(&self, info: &StreamInfo) {
        {
            let mut seen = self
                .seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            seen.transport = Some(info.transport_name().to_owned());
            seen.codec = Some(info.codec.name().to_owned());
            seen.width = info.width;
            seen.height = info.height;
            seen.info_fps = info.fps;
        }
        println!(
            "info {}x{}@{} codec={} transport={} points={}x{} input={:?}",
            info.width,
            info.height,
            info.fps,
            info.codec.name(),
            info.transport_name(),
            info.point_width,
            info.point_height,
            info.input_space,
        );
    }

    fn on_video(&self, frame: AccessUnit<'_>) {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.frames = seen.frames.saturating_add(1);
        if frame.keyframe {
            seen.keyframes = seen.keyframes.saturating_add(1);
            if seen.first_keyframe.is_none() {
                seen.first_keyframe = Some((frame.data.len(), hex_prefix(frame.data, 12)));
            }
        }
        if let Ok(mut file) = self.dump.lock()
            && let Some(file) = file.as_mut()
        {
            use std::io::Write as _;
            let _ = file.write_all(frame.data);
        }
        seen.first_pts.get_or_insert(frame.pts_us);
        seen.last_pts = frame.pts_us;
        self.bytes
            .fetch_add(frame.data.len() as u64, Ordering::Relaxed);
    }

    fn on_audio(&self, packet: AudioPacket<'_>) {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.audio = seen.audio.saturating_add(1);
        if seen.first_audio.is_none() {
            seen.first_audio = Some(format!(
                "{:?} {}Hz {}ch {} samples/{}B pts={}",
                packet.encoding,
                packet.sample_rate,
                packet.channels,
                packet.samples_per_frame,
                packet.data.len(),
                packet.pts_us
            ));
        }
    }

    fn on_clipboard(&self, text: &str) {
        println!("clipboard {} bytes: {:?}", text.len(), text);
    }

    fn on_notice(&self, text: &str) {
        println!("notice {text:?}");
    }

    fn on_capabilities(&self, features: &HostFeatures) {
        println!(
            "capabilities version={} audio={} codecs={:?} clipboard={} fpsControl={} \
             heartbeat={} displays={:?}",
            features.version,
            features.audio,
            features.audio_codecs,
            features.clipboard,
            features.frame_rate_control,
            features.heartbeat,
            features
                .displays
                .iter()
                .map(|display| (
                    display.id,
                    display.width,
                    display.height,
                    display.name.as_str()
                ))
                .collect::<Vec<_>>()
        );
    }

    fn on_closed(&self, reason: &CloseReason) {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        seen.closed_reason = Some(reason.to_string());
        println!("closed {reason}");
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(options) = parse(std::env::args().skip(1))? else {
        return Ok(());
    };
    let (host, port) = options
        .address
        .rsplit_once(':')
        .ok_or("--address must be HOST:PORT")?;
    let port: u16 = port.parse()?;

    let mut request = ConnectRequest::new(host, port);
    request.codec = options.codec;
    request.width = options.width;
    request.height = options.height;
    request.fps = options.fps;
    request.bitrate_kbps = options.bitrate_kbps;
    request.media = if options.udp {
        MediaTransport::Udp
    } else {
        MediaTransport::Tcp
    };
    if let Some(path) = options.pinned_file.as_deref() {
        let raw = std::fs::read_to_string(path)?;
        request.auth = oyna_viewer::Auth::Pinned(oyna_pairing::PairingKey::parse(raw.trim())?);
    } else if let Some(code) = options.pinned.as_deref() {
        request.auth = oyna_viewer::Auth::Pinned(oyna_pairing::PairingKey::parse(code)?);
    }

    let probe = Arc::new(Probe::new(options.dump.clone())?);
    let runtime = ViewerRuntime::new();
    let connect_started = Instant::now();
    let handle = runtime
        .connect(&request, Arc::clone(&probe) as Arc<dyn SessionSink>)
        .await?;
    let connect_ms = u64::try_from(connect_started.elapsed().as_millis()).unwrap_or(u64::MAX);
    println!("connected {} in {connect_ms}ms", options.address);
    if options.audio {
        handle.set_audio(true, true);
    }

    let watch_started = Instant::now();
    let deadline = watch_started + Duration::from_secs(options.seconds);
    let mut input_sent: u64 = 0;
    let mut step: u16 = 0;
    while Instant::now() < deadline {
        if options.send_input {
            let x = 400u16.saturating_add((step.saturating_mul(25)) % 801);
            handle.send_pointer(PointerEvent::moved(x, 400));
            input_sent = input_sent.saturating_add(1);
            if step == 1 {
                handle.send_key(true, 0xFFE1);
                input_sent = input_sent.saturating_add(1);
            } else if step == 2 {
                handle.send_key(false, 0xFFE1);
                input_sent = input_sent.saturating_add(1);
            }
            step = step.wrapping_add(1);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let watch_elapsed = watch_started.elapsed();
    let metrics = handle.metrics();
    println!("{}", probe.report());
    println!("metrics {metrics:?}");
    handle.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    if options.json {
        let json_line = probe.json_result(connect_ms, watch_elapsed, &metrics, input_sent)?;
        println!("JSON_RESULT:{json_line}");
    }
    Ok(())
}
