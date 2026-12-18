//! Device-TLS rig probe: connect to a host with this machine's real identity.
//!
//! `cargo run -p oyna-viewer --example device_probe -- <device-dir> <host:port>`
//!
//! Prints the first-frame latency and the audio packet count, then closes. The
//! probe opens the platform key store, so it runs on the machine whose identity
//! is being tested (Windows today).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg(target_os = "windows")]
mod imp {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use oyna_device::DeviceRuntime;
    use oyna_transport::codec::Codec;
    use oyna_viewer::{
        AccessUnit, AudioPacket, Auth, CodecRequest, ConnectRequest, MediaTransport, SessionSink,
        StreamInfo, ViewerRuntime,
    };

    struct Sink {
        start: Instant,
        frames: AtomicU64,
        keyframes: AtomicU64,
        audio: AtomicU64,
    }

    impl SessionSink for Sink {
        fn on_info(&self, info: &StreamInfo) {
            println!(
                "info {}x{}@{} codec={} transport={}",
                info.width,
                info.height,
                info.fps,
                info.codec.name(),
                info.transport_name()
            );
        }

        fn on_video(&self, frame: AccessUnit<'_>) {
            let count = self.frames.fetch_add(1, Ordering::Relaxed) + 1;
            if frame.keyframe {
                self.keyframes.fetch_add(1, Ordering::Relaxed);
            }
            if count == 1 {
                println!(
                    "FIRST_FRAME {} ms keyframe={} pts={}",
                    self.start.elapsed().as_millis(),
                    frame.keyframe,
                    frame.pts_us
                );
            }
        }

        fn on_audio(&self, _packet: AudioPacket<'_>) {
            self.audio.fetch_add(1, Ordering::Relaxed);
        }

        fn on_closed(&self, reason: &oyna_viewer::CloseReason) {
            println!("closed {reason}");
        }
    }

    pub(crate) async fn run() -> Result<(), Box<dyn std::error::Error>> {
        let mut args = std::env::args().skip(1);
        let directory = args
            .next()
            .expect("usage: device_probe <device-dir> [host:port]");
        let address = args.next().unwrap_or_else(|| {
            // The rig Mac from `OYNA_MAC_HOST` (scripts/RIG.md), else loopback.
            let host = std::env::var("OYNA_MAC_HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
            format!("{host}:5901")
        });
        let (host, port) = address
            .rsplit_once(':')
            .ok_or("address must be HOST:PORT")?;
        let port: u16 = port.parse()?;

        let runtime = Arc::new(DeviceRuntime::open_windows(Path::new(&directory), "probe")?);
        let mut request = ConnectRequest::new(host, port);
        request.auth = Auth::Device;
        request.media = MediaTransport::Udp;
        request.codec = CodecRequest::Single(Codec::Hevc);
        request.width = 2560;
        request.height = 1440;
        request.fps = 60;
        request.bitrate_kbps = 20_000;

        let sink = Arc::new(Sink {
            start: Instant::now(),
            frames: AtomicU64::new(0),
            keyframes: AtomicU64::new(0),
            audio: AtomicU64::new(0),
        });
        let handle = ViewerRuntime::with_device(runtime)
            .connect(&request, Arc::clone(&sink) as Arc<dyn SessionSink>)
            .await?;
        handle.set_audio(true, true);
        let mut prev_frames = 0u64;
        let mut prev_audio = 0u64;
        for sec in 1..=12 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let f = sink.frames.load(Ordering::Relaxed);
            let k = sink.keyframes.load(Ordering::Relaxed);
            let a = sink.audio.load(Ordering::Relaxed);
            let m = handle.metrics();
            println!(
                "t={sec:2}s fps={} key={} audio_s={} rtt={:.1}/{:.1}ms enc={:.1}ms transit={:.1}ms age={:.1}ms loss={:.2}%/{:.2}% pongs={}",
                f - prev_frames,
                k,
                a - prev_audio,
                m.rtt_ms,
                m.rtt_p95_ms,
                m.encode_ms,
                m.transit_ms,
                m.capture_age_ms,
                m.packet_loss_pct,
                m.packet_loss_p95_pct,
                m.pongs,
            );
            prev_frames = f;
            prev_audio = a;
        }
        println!(
            "TOTALS frames={} keyframes={} audio={}",
            sink.frames.load(Ordering::Relaxed),
            sink.keyframes.load(Ordering::Relaxed),
            sink.audio.load(Ordering::Relaxed)
        );
        handle.close();
        tokio::time::sleep(Duration::from_millis(500)).await;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    imp::run().await
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("device_probe is only available on Windows");
}
