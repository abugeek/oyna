#![allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use oyna_host_ffi::{RemoteSession, ViewerAuth, ViewerConfig, ViewerEvents, ViewerStreamInfo};

struct Events {
    start: Instant,
    frames: AtomicU64,
    keyframes: AtomicU64,
    audio_chunks: AtomicU64,
}

impl ViewerEvents for Events {
    fn on_info(&self, info: ViewerStreamInfo) {
        println!(
            "STREAM_INFO: {}x{}@{} codec={} udp={} encrypted={}",
            info.width, info.height, info.fps, info.codec, info.udp, info.encrypted
        );
    }

    fn on_video(&self, data: Vec<u8>, pts_us: u64, keyframe: bool) {
        let count = self.frames.fetch_add(1, Ordering::Relaxed) + 1;
        if keyframe {
            self.keyframes.fetch_add(1, Ordering::Relaxed);
        }
        if count == 1 {
            println!(
                "FIRST_FRAME: {} ms keyframe={} pts={} bytes={}",
                self.start.elapsed().as_millis(),
                keyframe,
                pts_us,
                data.len()
            );
        }
    }

    fn on_audio(
        &self,
        data: Vec<u8>,
        _pts_us: u64,
        rate: u32,
        channels: u8,
        encoding: u8,
        _samples: u16,
    ) {
        let count = self.audio_chunks.fetch_add(1, Ordering::Relaxed) + 1;
        if count == 1 || count.is_multiple_of(50) {
            println!(
                "AUDIO: chunk={count} bytes={} rate={rate} ch={channels} enc={encoding}",
                data.len()
            );
        }
    }

    fn on_clipboard(&self, text: String) {
        println!("CLIPBOARD: len={}", text.len());
    }

    fn on_notice(&self, notice: String) {
        println!("NOTICE: {notice}");
    }

    fn on_closed(&self, reason: String) {
        println!("CLOSED: {reason}");
    }

    fn on_resume(&self, state: String) {
        println!("RESUME: {state}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let target = args
        .next()
        .unwrap_or_else(|| "192.168.1.5:5901".to_string());
    let (host, port_str) = target.rsplit_once(':').unwrap_or((&target, "5901"));
    let port: u16 = port_str.parse()?;

    let home = std::env::var("HOME")?;
    let device_dir = PathBuf::from(home)
        .join("Library/Application Support/dev.oyna.hostapp/device")
        .to_string_lossy()
        .to_string();

    println!("Connecting to {host}:{port} using device dir: {device_dir} ...");
    let config = ViewerConfig {
        host: host.to_string(),
        port,
        device_dir,
        instance_name: "Mac Viewer Probe".to_string(),
        auth: ViewerAuth::Device,
        width: 2560,
        height: 1440,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: 2, // HEVC
        udp: true,
    };

    let events = Arc::new(Events {
        start: Instant::now(),
        frames: AtomicU64::new(0),
        keyframes: AtomicU64::new(0),
        audio_chunks: AtomicU64::new(0),
    });

    let session = RemoteSession::connect(config, events.clone())?;
    println!("Session connected successfully! Streaming for 10 seconds...");

    for i in 1..=10 {
        std::thread::sleep(Duration::from_secs(1));
        // Exercise input injection: send pointer move (action 0, no button, no scroll)
        session.send_pointer(500 + (i * 20) as u16, 500, 0, 0, 0, 0);
        let m = session.metrics();
        println!(
            "METRICS: rtt={:.1}ms pongs={} loss={:.1}% encode={:.1}ms transit={:.1}ms",
            m.rtt_ms, m.pongs, m.packet_loss_pct, m.encode_ms, m.transit_ms
        );
    }

    let frames = events.frames.load(Ordering::Relaxed);
    let keyframes = events.keyframes.load(Ordering::Relaxed);
    let audio = events.audio_chunks.load(Ordering::Relaxed);
    println!("SUMMARY: total_frames={frames} keyframes={keyframes} audio_chunks={audio}");

    session.close();
    std::thread::sleep(Duration::from_millis(500));
    println!("Done.");
    Ok(())
}
