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
    MediaTransport, SessionSink, StreamInfo, ViewerRuntime,
};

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
  --dump PATH           write received access units (Annex-B) to PATH
  --audio               switch host audio on after connect
  --help                print this text
";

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
    dump: Option<String>,
    audio: bool,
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
        dump: None,
        audio: false,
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
            "--width" => options.width = next_value(&mut args, "--width")?.parse()?,
            "--height" => options.height = next_value(&mut args, "--height")?.parse()?,
            "--fps" => options.fps = next_value(&mut args, "--fps")?.parse()?,
            "--bitrate" => options.bitrate_kbps = next_value(&mut args, "--bitrate")?.parse()?,
            "--seconds" => options.seconds = next_value(&mut args, "--seconds")?.parse()?,
            "--pinned" => options.pinned = Some(next_value(&mut args, "--pinned")?),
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
}

impl SessionSink for Probe {
    fn on_info(&self, info: &StreamInfo) {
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
    if let Some(code) = options.pinned.as_deref() {
        request.auth = oyna_viewer::Auth::Pinned(oyna_pairing::PairingKey::parse(code)?);
    }

    let probe = Arc::new(Probe::new(options.dump.clone())?);
    let runtime = ViewerRuntime::new();
    let handle = runtime
        .connect(&request, Arc::clone(&probe) as Arc<dyn SessionSink>)
        .await?;
    println!("connected {}", options.address);
    if options.audio {
        handle.set_audio(true, true);
    }

    let deadline = Instant::now() + Duration::from_secs(options.seconds);
    while Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    println!("{}", probe.report());
    println!("metrics {:?}", handle.metrics());
    handle.close();
    tokio::time::sleep(Duration::from_millis(100)).await;
    Ok(())
}
