//! DXGI Desktop Duplication + NVENC encoder for the Windows host.
//!
//! DXGI is used instead of Windows.Graphics.Capture because WGC is capped near
//! 60 fps on this desktop while Desktop Duplication delivers the monitor's
//! native refresh. The duplication texture is BGRA8; NVENC consumes it
//! directly through a registered D3D11 resource.

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]
#![expect(clippy::borrow_as_ptr, reason = "the Win32 FFI requires a raw pointer")]
#![expect(
    clippy::needless_pass_by_value,
    reason = "the API deliberately takes ownership"
)]

use std::io::Write;
use std::process::{Child, ChildStdin};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::CaptureError;
use windows_capture::monitor::Monitor;

mod clock;
mod converter;
mod encode;
mod nvenc_config;
mod pipeline;
#[cfg(test)]
mod tests;
mod wgc;
mod wgc_record;

pub use clock::{host_monotonic_us, qpc_us};
pub use nvenc_config::probe_hardware_encoders;
use pipeline::{SessionPipeline, capture_loop};
pub use wgc::run_wgc_worker;
use wgc::start_wgc_worker;

/// Host stage durations measured by the capture thread for one frame.
///
/// `send_us` is measured inside the sink (packetisation and queue hand-off), so
/// it is not part of this record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameStages {
    pub capture_us: u32,
    pub encode_us: u32,
}

/// Receives encoded H.264 access units from the capture thread.
pub trait FrameSink: Send + Sync {
    fn deliver(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
    );

    /// Delivers a frame together with its measured host stages.
    ///
    /// The default keeps every existing sink (and test double) working; sinks
    /// that aggregate latency override it.
    fn deliver_timed(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
        _stages: FrameStages,
    ) {
        self.deliver(data, keyframe, pts_us, capture_host_us, send_host_us);
    }
}

pub struct CaptureFlags {
    pub stop: Arc<AtomicBool>,
    pub force_keyframe: Arc<AtomicBool>,
    pub wgc_closed: Arc<AtomicBool>,
    pub epoch_us: Arc<AtomicU64>,
    pub sink: Arc<dyn FrameSink>,
    pub fps: u32,
    pub bitrate_bps: u32,
    /// Live client targets. The capture thread rebuilds the NVENC session when
    /// these differ from the current encoder state.
    pub desired_width: AtomicU32,
    pub desired_height: AtomicU32,
    pub desired_bitrate_bps: AtomicU32,
    pub desired_fps: AtomicU32,
    pub codec: u8,
    /// Use a quality-oriented NVENC preset and VBR instead of latency-first
    /// P3 + CBR. Costs a few milliseconds of encode time.
    pub encode_quality: bool,
}

impl std::fmt::Debug for CaptureFlags {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CaptureFlags")
            .field("fps", &self.fps)
            .field("bitrate_bps", &self.bitrate_bps)
            .field("codec", &self.codec)
            .field("encode_quality", &self.encode_quality)
            .finish_non_exhaustive()
    }
}

/// Converts a measured duration to whole microseconds, saturating.
fn micros_u32(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

fn session_epoch(flags: &CaptureFlags, capture_host_us: u64) -> u64 {
    let mut current = flags.epoch_us.load(Ordering::Relaxed);
    if current == 0 {
        let _ = flags.epoch_us.compare_exchange(
            0,
            capture_host_us,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        current = flags.epoch_us.load(Ordering::Relaxed);
    }
    current
}

enum CaptureBackend {
    Dxgi {
        /// Set once the shared capture thread has dropped this viewer's encoder.
        released: Arc<AtomicBool>,
    },
    WgcWorker {
        child: Child,
        stdin: Arc<Mutex<ChildStdin>>,
        reader: JoinHandle<()>,
        controller: JoinHandle<()>,
    },
}

pub struct WindowsCaptureControl {
    flags: Arc<CaptureFlags>,
    backend: Option<CaptureBackend>,
}

impl std::fmt::Debug for WindowsCaptureControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsCaptureControl")
            .field("flags", &self.flags)
            .finish_non_exhaustive()
    }
}

impl WindowsCaptureControl {
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        let Some(backend) = self.backend.take() else {
            return;
        };
        match backend {
            CaptureBackend::Dxgi { released } => {
                let deadline = Instant::now() + Duration::from_secs(2);
                while !released.load(Ordering::Acquire) && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(5));
                }
            }
            CaptureBackend::WgcWorker {
                mut child,
                stdin,
                reader,
                controller,
            } => {
                if let Ok(mut stdin) = stdin.lock() {
                    if let Err(error) = stdin.write_all(b"Q\n") {
                        tracing::warn!(?error, "stdin.write_all failed");
                    }
                    if let Err(error) = stdin.flush() {
                        tracing::warn!(?error, "stdin.flush failed");
                    }
                }
                let deadline = Instant::now() + Duration::from_secs(2);
                let mut exited = false;
                while Instant::now() < deadline {
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            exited = true;
                            break;
                        }
                        Ok(None) => thread::sleep(Duration::from_millis(25)),
                        Err(_) => break,
                    }
                }
                if !exited && let Err(error) = child.kill() {
                    tracing::debug!(?error, "child.kill failed");
                }
                if let Err(error) = child.wait() {
                    tracing::debug!(?error, "child.wait failed");
                }
                if let Err(error) = reader.join() {
                    tracing::debug!(?error, "reader.join failed");
                }
                if let Err(error) = controller.join() {
                    tracing::debug!(?error, "controller.join failed");
                }
            }
        }
    }
}

impl Drop for WindowsCaptureControl {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[derive(Debug)]
pub struct WindowsCapture;

impl WindowsCapture {
    pub fn start(
        monitor: Monitor,
        flags: Arc<CaptureFlags>,
    ) -> Result<WindowsCaptureControl, CaptureError> {
        // DXGI Desktop Duplication is the default at every rate. The optional
        // WGC backend is isolated in a child process because WinRT's capture
        // teardown can fault on a second in-process session. Each new client
        // therefore gets a clean WGC process instead of falling back to DXGI.
        if std::env::var("ORCHARD_WGC_CAPTURE").is_ok_and(|value| value == "1") {
            match start_wgc_worker(monitor, Arc::clone(&flags)) {
                Ok(control) => return Ok(control),
                Err(error) => {
                    tracing::warn!(%error, "WGC worker failed to start; using DXGI for this session");
                }
            }
        }
        start_dxgi(monitor, flags)
    }
}

/// Desktop Duplication allows one duplication of an output per process, so
/// every DXGI viewer shares a single capture thread. Each viewer keeps its own
/// NVENC session (own size, bitrate and codec) fed from the same frames.
struct CaptureHub {
    pending: Mutex<Vec<(Arc<CaptureFlags>, Arc<AtomicBool>)>>,
}

static HUB: Mutex<Option<Arc<CaptureHub>>> = Mutex::new(None);

fn start_dxgi(
    monitor: Monitor,
    flags: Arc<CaptureFlags>,
) -> Result<WindowsCaptureControl, CaptureError> {
    let released = Arc::new(AtomicBool::new(false));
    let mut registry = HUB
        .lock()
        .map_err(|_| "capture hub registry poisoned".to_string())?;
    if let Some(hub) = registry.as_ref() {
        hub.pending
            .lock()
            .map_err(|_| "capture hub queue poisoned".to_string())?
            .push((Arc::clone(&flags), Arc::clone(&released)));
    } else {
        let hub = Arc::new(CaptureHub {
            pending: Mutex::new(vec![(Arc::clone(&flags), Arc::clone(&released))]),
        });
        let thread_hub = Arc::clone(&hub);
        thread::Builder::new()
            .name("opv2-win-capture".to_string())
            .spawn(move || run_hub(monitor, &thread_hub))
            .map_err(|error| format!("spawn capture thread: {error}"))?;
        *registry = Some(hub);
    }
    Ok(WindowsCaptureControl {
        flags,
        backend: Some(CaptureBackend::Dxgi { released }),
    })
}

fn run_hub(monitor: Monitor, hub: &CaptureHub) {
    let mut pipelines: Vec<SessionPipeline> = Vec::new();
    loop {
        match capture_loop(monitor, hub, &mut pipelines) {
            Ok(()) => return,
            Err(error) => {
                tracing::error!(
                    %error,
                    "capture lost; retrying (unlock the desktop / restore the display)"
                );
                // The duplication's D3D device is gone, so every encoder built
                // on it is too. Each viewer rebuilds its NVENC session.
                for pipeline in &mut pipelines {
                    pipeline.reset_after_capture_loss();
                }
                let mut waited_ms = 0;
                while waited_ms < 1_000 {
                    thread::sleep(Duration::from_millis(100));
                    waited_ms += 100;
                    if sync_sessions(hub, &mut pipelines) {
                        return;
                    }
                }
            }
        }
    }
}

/// Adopts newly registered viewers and drops stopped ones. Returns true when
/// no viewer is left and the hub has been unregistered, so the thread exits.
fn sync_sessions(hub: &CaptureHub, pipelines: &mut Vec<SessionPipeline>) -> bool {
    if let Ok(mut pending) = hub.pending.lock() {
        pipelines.extend(
            pending
                .drain(..)
                .map(|(flags, released)| SessionPipeline::new(flags, released)),
        );
    }
    pipelines.retain(|pipeline| !pipeline.flags.stop.load(Ordering::Relaxed));
    if !pipelines.is_empty() {
        return false;
    }
    // Registration pushes under the registry lock, so re-checking under it
    // cannot lose a viewer that arrives while the hub is retiring.
    let Ok(mut registry) = HUB.lock() else {
        return true;
    };
    let late = hub
        .pending
        .lock()
        .map(|mut pending| std::mem::take(&mut *pending))
        .unwrap_or_default();
    if late.is_empty() {
        *registry = None;
        return true;
    }
    pipelines.extend(
        late.into_iter()
            .map(|(flags, released)| SessionPipeline::new(flags, released)),
    );
    false
}
