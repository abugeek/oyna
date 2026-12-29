#![allow(clippy::cast_sign_loss, clippy::cast_possible_truncation)]

#[cfg(target_os = "macos")]
mod probe {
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

        fn on_clipboard_picture(&self) {
            println!("clipboard picture arrived");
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

    pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
        let mut args = std::env::args().skip(1).peekable();
        // Defaults to the rig PC from `OYNA_WIN_HOST` (scripts/RIG.md), else loopback.
        let mut target = format!(
            "{}:5901",
            std::env::var("OYNA_WIN_HOST").unwrap_or_else(|_| "127.0.0.1".to_string())
        );
        let mut auth = ViewerAuth::Device;
        let mut codec = 2; // HEVC
        let mut udp = true;
        let mut secs = 10;
        let mut send_input = true;

        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--one-off" => auth = ViewerAuth::OneOff,
                "--plain" => auth = ViewerAuth::Plain,
                "--h264" => codec = 1,
                "--hevc" => codec = 2,
                "--tcp" => udp = false,
                "--no-input" => send_input = false,
                "--secs" => {
                    if let Some(s) = args.next() {
                        secs = s.parse().unwrap_or(10);
                    }
                }
                other if !other.starts_with("--") => {
                    target = other.to_string();
                }
                _ => {}
            }
        }

        let (host, port_str) = target.rsplit_once(':').unwrap_or((&target, "5901"));
        let port: u16 = port_str.parse()?;

        let home = std::env::var("HOME")?;
        let device_dir = PathBuf::from(home)
            .join("Library/Application Support/oyna.abugeek.macos/device")
            .to_string_lossy()
            .to_string();

        println!(
            "Connecting to {host}:{port} (codec={codec}, udp={udp}, auth={auth:?}) using device dir: {device_dir} ..."
        );
        let config = ViewerConfig {
            host: host.to_string(),
            port,
            device_dir,
            instance_name: "Mac Viewer Probe".to_string(),
            auth,
            width: 2560,
            height: 1440,
            fps: 60,
            bitrate_kbps: 20_000,
            codec,
            udp,
        };

        let events = Arc::new(Events {
            start: Instant::now(),
            frames: AtomicU64::new(0),
            keyframes: AtomicU64::new(0),
            audio_chunks: AtomicU64::new(0),
        });

        let session = RemoteSession::connect(config, events.clone())?;
        println!("Session connected successfully! Streaming for {secs} seconds...");

        for i in 1..=secs {
            std::thread::sleep(Duration::from_secs(1));
            // A first-frame measurement should leave the remote cursor alone.
            if send_input {
                session.send_pointer(500 + (i * 20) as u16, 500, 0, 0, 0, 0);
            }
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
}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    probe::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {}
