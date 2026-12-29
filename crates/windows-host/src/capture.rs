//! DXGI Desktop Duplication + NVENC encoder for the Windows host.
//!
//! DXGI is used instead of Windows.Graphics.Capture because WGC is capped near
//! 60 fps on this desktop while Desktop Duplication delivers the monitor's
//! native refresh. The duplication texture is BGRA8; NVENC consumes it
//! directly through a registered D3D11 resource.

#![allow(unsafe_code)]
#![allow(clippy::undocumented_unsafe_blocks)]
#![allow(clippy::borrow_as_ptr)]
#![allow(clippy::needless_pass_by_value)]

use std::error::Error;
#[cfg(test)]
use std::io::Read;
use std::io::{self, BufRead, Write};
use std::net::TcpStream;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nvenc::bitstream::BitStream;
use nvenc::encoder::{Encoder, ReconfigureParams, RegisteredResource};
use nvenc::session::{InitParams, Session};
use nvenc::sys::enums::{
    NVencBufferFormat, NVencParamsRcMode, NVencPicStruct, NVencPicType, NVencTuningInfo,
};
use nvenc::sys::guids::{
    NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_PRESET_P2_GUID,
    NV_ENC_PRESET_P6_GUID,
};
use nvenc::sys::structs::{Guid, NVencConfig, NVencRcParams};
use oyna_transport::codec::{Codec, CodecSet, WIRE_AV1, WIRE_HEVC};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
    ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CULL_NONE, D3D11_FILL_SOLID,
    D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE,
    D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC, D3D11_SDK_VERSION, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader, ID3D11RasterizerState,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter, IDXGIFactory1};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::core::PCSTR;
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::dxgi_duplication_api::{DxgiDuplicationApi, DxgiDuplicationFormat};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

use crate::shm_ring::{DEFAULT_RING_CAPACITY, ShmRingReader, ShmRingWriter};
/// The engine's sink and frame type, re-exported so the capture code and the
/// examples keep their existing names.
pub use oyna_host_engine::{EncodedFrame, FrameSink};
use oyna_host_engine::{EncoderChange, EncoderSettings};

/// WGC runs in a short-lived child process. WinRT's capture teardown can fault
/// when a second session starts in the same process, so each WGC session owns a
/// fresh process and exits it after the client disconnects. The parent side of
/// the pipe is deliberately simple: fixed-size little-endian records carrying
/// one encoded access unit plus its host timestamps.
const WGC_FRAME_MAGIC: [u8; 4] = *b"OWF1";
const WGC_RECORD_FRAME: u8 = 1;
#[cfg(test)]
const MAX_WGC_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// magic + record kind + keyframe byte + two reserved bytes + three u64
/// timestamps + u32 payload length.
const WGC_RECORD_HEADER: usize = 4 + 1 + 1 + 2 + 8 + 8 + 8 + 4;

#[cfg(test)]
#[derive(Debug)]
struct WgcFrameRecord<'a> {
    keyframe: bool,
    pts_us: u64,
    capture_host_us: u64,
    send_host_us: u64,
    data: &'a [u8],
}

fn write_frame_record(
    writer: &mut impl Write,
    data: &[u8],
    keyframe: bool,
    pts_us: u64,
    capture_host_us: u64,
    send_host_us: u64,
) -> io::Result<()> {
    let data_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut header = [0u8; WGC_RECORD_HEADER];
    header[0..4].copy_from_slice(&WGC_FRAME_MAGIC);
    header[4] = WGC_RECORD_FRAME;
    header[5] = u8::from(keyframe);
    header[8..16].copy_from_slice(&pts_us.to_be_bytes());
    header[16..24].copy_from_slice(&capture_host_us.to_be_bytes());
    header[24..32].copy_from_slice(&send_host_us.to_be_bytes());
    header[32..36].copy_from_slice(&data_len.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(data)?;
    writer.flush()
}

/// Reads exactly `buffer.len()` bytes, returning `false` on a clean EOF before
/// any byte was read. A partial record is an error.
#[cfg(test)]
fn read_exact_or_eof(reader: &mut impl Read, buffer: &mut [u8]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated WGC worker record",
                ));
            }
            Ok(count) => filled += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

#[cfg(test)]
fn read_frame_record<'a>(
    reader: &mut impl Read,
    buffer: &'a mut Vec<u8>,
) -> io::Result<Option<WgcFrameRecord<'a>>> {
    let mut header = [0u8; WGC_RECORD_HEADER];
    if !read_exact_or_eof(reader, &mut header)? {
        return Ok(None);
    }
    if header[0..4] != WGC_FRAME_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid WGC worker record magic",
        ));
    }
    if header[4] != WGC_RECORD_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unknown WGC worker record kind {}", header[4]),
        ));
    }
    let length = u32::from_be_bytes(
        header[32..36]
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "record length"))?,
    ) as usize;
    if length > MAX_WGC_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("WGC worker frame is too large ({length} bytes)"),
        ));
    }
    buffer.resize(length, 0);
    if !read_exact_or_eof(reader, buffer)? {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "missing WGC worker frame payload",
        ));
    }
    let value = |range: std::ops::Range<usize>| -> u64 {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&header[range]);
        u64::from_be_bytes(bytes)
    };
    Ok(Some(WgcFrameRecord {
        keyframe: header[5] != 0,
        pts_us: value(8..16),
        capture_host_us: value(16..24),
        send_host_us: value(24..32),
        data: buffer,
    }))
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

type WgcError = Box<dyn Error + Send + Sync>;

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
    ) -> Result<WindowsCaptureControl, String> {
        // Windows Graphics Capture is the default: on several NVIDIA driver
        // versions DXGI Desktop Duplication returns a black desktop while WGC
        // returns the real one (measured on this rig, 2026-11-03). WGC is
        // isolated in a child process because WinRT's capture teardown can
        // fault on a second in-process session; `OYNA_DXGI_CAPTURE=1` forces
        // the old path for a machine where WGC is the broken one.
        if !std::env::var("OYNA_DXGI_CAPTURE").is_ok_and(|value| value == "1") {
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

/// Rig diagnostic: the first duplication frame is written only once.
static ACQUIRED_DUMPED: AtomicBool = AtomicBool::new(false);

/// Rig diagnostic: the first copied frame texture is written only once.
static LAST_FRAME_DUMPED: AtomicBool = AtomicBool::new(false);

static HUB: Mutex<Option<Arc<CaptureHub>>> = Mutex::new(None);

fn start_dxgi(monitor: Monitor, flags: Arc<CaptureFlags>) -> Result<WindowsCaptureControl, String> {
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
    prepare_converter();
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
        .map_or_default(|mut pending| std::mem::take(&mut *pending));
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

/// The executable that understands `--wgc-worker`.
///
/// The CLI is itself. The WinUI shell ships `oyna-win-host.exe` beside
/// `Oyna.WinUI.exe`, because WinUI has no console loop to become a worker.
fn wgc_worker_executable() -> Result<std::path::PathBuf, String> {
    let current = std::env::current_exe()
        .map_err(|error| format!("locate the host executable for WGC worker: {error}"))?;
    if let Some(directory) = current.parent() {
        let sibling = directory.join("oyna-win-host.exe");
        if sibling.is_file() {
            return Ok(sibling);
        }
    }
    Ok(current)
}

/// Cyclic intra-refresh schedule for NVENC: refreshes the entire frame smoothly
/// across `refresh_frames` consecutive P-frames every `period_frames` without
/// ever emitting a periodic multi-kilobyte IDR burst over Wi-Fi.
fn intra_refresh_params(fps: u32) -> (u32, u32) {
    let fps = fps.max(1);
    let period = fps.saturating_mul(2).max(60);
    let count = (fps / 2).clamp(15, 60).min(period - 1);
    (period, count)
}

fn encoder_gop(active: &ActiveEncoder, fps: u32) -> u64 {
    match active {
        // NVENC uses cyclic intra-refresh with infinite GOP; frame 0 still
        // triggers an initial IDR (`0 % u64::MAX == 0`) and on-demand forced
        // keyframes still emit IDRs.
        ActiveEncoder::Nvenc { .. } => u64::MAX,
        ActiveEncoder::WmfHardware(_) | ActiveEncoder::WmfSoftware { .. } => {
            u64::from(fps.max(1).saturating_mul(PERIODIC_IDR_SECONDS))
        }
    }
}

fn start_wgc_worker(
    monitor: Monitor,
    flags: Arc<CaptureFlags>,
) -> Result<WindowsCaptureControl, String> {
    static WORKER_SEQ: AtomicU64 = AtomicU64::new(1);
    let monitor_index = monitor
        .index()
        .map_err(|error| format!("read monitor index for WGC worker: {error}"))?;
    let epoch_us = session_epoch(&flags, host_monotonic_us());
    // Transfer encoded frames over a named shared-memory SPSC ring instead of
    // loopback TCP: zero socket copies, zero per-frame consumer heap
    // allocations, and sub-50 us Win32 event wakeups while keeping full WGC
    // process isolation.
    let channel = format!(
        "{}_{}_{}",
        std::process::id(),
        WORKER_SEQ.fetch_add(1, Ordering::Relaxed),
        epoch_us
    );
    let mut shm_reader = ShmRingReader::create(channel.clone(), DEFAULT_RING_CAPACITY)
        .map_err(|error| format!("create WGC shared-memory ring: {error}"))?;
    let executable = wgc_worker_executable()?;
    let mut child = Command::new(executable)
        .arg("--wgc-worker")
        .arg("--monitor")
        .arg(monitor_index.to_string())
        .arg("--fps")
        .arg(flags.fps.max(1).to_string())
        .arg("--codec")
        .arg(flags.codec.to_string())
        .arg("--bitrate-bps")
        .arg(flags.bitrate_bps.max(1).to_string())
        .arg("--width")
        .arg(flags.desired_width.load(Ordering::Relaxed).to_string())
        .arg("--height")
        .arg(flags.desired_height.load(Ordering::Relaxed).to_string())
        .arg("--epoch-us")
        .arg(epoch_us.to_string())
        .arg(if flags.encode_quality {
            "--encode-quality"
        } else {
            "--no-encode-quality"
        })
        .arg("--worker-shm")
        .arg(shm_reader.channel())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("spawn WGC worker: {error}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "WGC worker stdin was not piped".to_string())?;

    if !shm_reader.wait_connected(Duration::from_secs(5)) {
        if let Err(error) = child.kill() {
            tracing::debug!(?error, "child.kill failed");
        }
        if let Err(error) = child.wait() {
            tracing::debug!(?error, "child.wait failed");
        }
        return Err("WGC worker did not attach to its shared-memory ring".to_string());
    }

    let sink = Arc::clone(&flags.sink);
    let reader_flags = Arc::clone(&flags);
    let reader = thread::Builder::new()
        .name("opv2-wgc-worker-reader".to_string())
        .spawn(move || {
            loop {
                match shm_reader.read_next(&reader_flags.stop, |frame| sink.on_encoded(frame)) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(error) => {
                        if !reader_flags.stop.load(Ordering::Relaxed) {
                            tracing::error!(%error, "WGC worker shared-memory ring failed");
                        }
                        reader_flags.stop.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
        });
    let reader = match reader {
        Ok(reader) => reader,
        Err(error) => {
            if let Err(error) = child.kill() {
                tracing::debug!(?error, "child.kill failed");
            }
            if let Err(error) = child.wait() {
                tracing::debug!(?error, "child.wait failed");
            }
            return Err(format!("spawn WGC worker reader: {error}"));
        }
    };

    let stdin = Arc::new(Mutex::new(stdin));
    let controller_stdin = Arc::clone(&stdin);
    let controller_flags = Arc::clone(&flags);
    let controller = thread::Builder::new()
        .name("opv2-wgc-worker-control".to_string())
        .spawn(move || {
            let mut last_width = controller_flags.desired_width.load(Ordering::Relaxed);
            let mut last_height = controller_flags.desired_height.load(Ordering::Relaxed);
            let mut last_bitrate = controller_flags.desired_bitrate_bps.load(Ordering::Relaxed);
            let mut last_fps = controller_flags.desired_fps.load(Ordering::Relaxed);
            while !controller_flags.stop.load(Ordering::Relaxed) {
                if controller_flags
                    .force_keyframe
                    .swap(false, Ordering::Relaxed)
                    && let Ok(mut stdin) = controller_stdin.lock()
                {
                    if let Err(error) = stdin.write_all(b"K\n") {
                        tracing::warn!(?error, "stdin.write_all failed");
                    }
                    if let Err(error) = stdin.flush() {
                        tracing::warn!(?error, "stdin.flush failed");
                    }
                }
                let width = controller_flags.desired_width.load(Ordering::Relaxed);
                let height = controller_flags.desired_height.load(Ordering::Relaxed);
                let bitrate = controller_flags.desired_bitrate_bps.load(Ordering::Relaxed);
                let fps = controller_flags.desired_fps.load(Ordering::Relaxed);
                if (width, height, bitrate, fps)
                    != (last_width, last_height, last_bitrate, last_fps)
                {
                    if let Ok(mut stdin) = controller_stdin.lock() {
                        if let Err(error) = writeln!(stdin, "R {width} {height} {bitrate} {fps}") {
                            tracing::warn!(?error, "writeln! failed");
                        }
                        if let Err(error) = stdin.flush() {
                            tracing::warn!(?error, "stdin.flush failed");
                        }
                    }
                    last_width = width;
                    last_height = height;
                    last_bitrate = bitrate;
                    last_fps = fps;
                }
                // Poll rapidly so on-demand keyframe requests and ABR updates
                // reach the WGC worker within ~5 ms instead of up to 50 ms.
                thread::sleep(Duration::from_millis(5));
            }
        });
    let controller = match controller {
        Ok(controller) => controller,
        Err(error) => {
            if let Err(error) = child.kill() {
                tracing::debug!(?error, "child.kill failed");
            }
            if let Err(error) = child.wait() {
                tracing::debug!(?error, "child.wait failed");
            }
            if let Err(error) = reader.join() {
                tracing::debug!(?error, "reader.join failed");
            }
            return Err(format!("spawn WGC worker controller: {error}"));
        }
    };

    tracing::info!(
        monitor = monitor_index,
        fps = flags.fps,
        width = flags.desired_width.load(Ordering::Relaxed),
        height = flags.desired_height.load(Ordering::Relaxed),
        "using Windows Graphics Capture in a restartable worker process"
    );
    Ok(WindowsCaptureControl {
        flags,
        backend: Some(CaptureBackend::WgcWorker {
            child,
            stdin,
            reader,
            controller,
        }),
    })
}

struct WgcCaptureControl {
    flags: Arc<CaptureFlags>,
    join: JoinHandle<()>,
}

impl WgcCaptureControl {
    fn stop(self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Err(error) = self.join.join() {
            tracing::debug!(?error, "join.join failed");
        }
    }
}

/// Runs the WGC capture side of the worker pipe. The parent starts one child
/// per session, so even a WinRT teardown fault cannot poison the next stream.
#[allow(clippy::too_many_arguments)]
pub fn run_wgc_worker(
    monitor_index: usize,
    fps: u32,
    codec: u8,
    bitrate_bps: u32,
    width: u32,
    height: u32,
    epoch_us: u64,
    worker_port: u16,
    worker_shm: Option<&str>,
    encode_quality: bool,
) -> Result<(), String> {
    let monitor = windows_capture::monitor::Monitor::from_index(monitor_index)
        .map_err(|error| format!("monitor {monitor_index}: {error:?}"))?;
    let sink: Arc<dyn FrameSink> = if let Some(channel) = worker_shm {
        let writer = ShmRingWriter::open(channel)
            .map_err(|error| format!("open WGC shared-memory ring {channel}: {error}"))?;
        Arc::new(WgcShmSink {
            writer: Mutex::new(writer),
        })
    } else if worker_port != 0 {
        let stream = TcpStream::connect(("127.0.0.1", worker_port))
            .map_err(|error| format!("connect to WGC parent on port {worker_port}: {error}"))?;
        if let Err(error) = stream.set_nodelay(true) {
            tracing::debug!(?error, "stream.set_nodelay failed");
        }
        Arc::new(WgcWorkerSink {
            stream: Mutex::new(io::BufWriter::with_capacity(256 * 1024, stream)),
        })
    } else {
        return Err("WGC worker requires --worker-shm or --worker-port".to_string());
    };
    let flags = Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe: Arc::new(AtomicBool::new(false)),
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::new(AtomicU64::new(epoch_us)),
        sink,
        fps: fps.max(1),
        bitrate_bps: bitrate_bps.max(1),
        desired_width: AtomicU32::new(width),
        desired_height: AtomicU32::new(height),
        desired_bitrate_bps: AtomicU32::new(bitrate_bps.max(1)),
        desired_fps: AtomicU32::new(fps.max(1)),
        codec,
        encode_quality,
    });
    // WGC runs in a fresh process per session. Compile its shaders while
    // WinRT creates the frame pool, on the same side of the process boundary.
    prepare_converter();
    let control = start_wgc(monitor, Arc::clone(&flags))?;
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|error| format!("read WGC worker command: {error}"))?;
        match line.trim() {
            "Q" | "q" => break,
            "K" | "k" => flags.force_keyframe.store(true, Ordering::Relaxed),
            other if other.starts_with('R') => {
                // `R width height bitrate fps`: the viewer changed what it
                // wants. The frame loop decides what that costs — a
                // reconfigure for a rate change, a rebuild for a new size —
                // so this only records the request (Phase 3 plan 02 M2).
                if let Some((width, height, bitrate, fps)) = parse_resize(other) {
                    flags.desired_width.store(width, Ordering::Relaxed);
                    flags.desired_height.store(height, Ordering::Relaxed);
                    flags.desired_bitrate_bps.store(bitrate, Ordering::Relaxed);
                    flags.desired_fps.store(fps, Ordering::Relaxed);
                } else {
                    tracing::warn!(command = other, "unreadable WGC worker resize");
                }
            }
            "" => {}
            other => tracing::warn!(command = other, "unknown WGC worker command"),
        }
    }
    control.stop();
    Ok(())
}

/// Reads `R width height bitrate fps`.
///
/// A malformed line is ignored rather than guessed at: a wrong size would
/// rebuild the encoder for nothing, and a wrong bitrate would be applied to a
/// live stream.
fn parse_resize(line: &str) -> Option<(u32, u32, u32, u32)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "R" {
        return None;
    }
    let width = parts.next()?.parse().ok()?;
    let height = parts.next()?.parse().ok()?;
    let bitrate = parts.next()?.parse().ok()?;
    let fps = parts.next()?.parse().ok()?;
    // A zero in any of them would make the encoder or the pacer divide by it.
    (width > 0 && height > 0 && bitrate > 0 && fps > 0).then_some((width, height, bitrate, fps))
}

struct WgcShmSink {
    writer: Mutex<ShmRingWriter>,
}

impl FrameSink for WgcShmSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        let Ok(mut writer) = self.writer.lock() else {
            return;
        };
        if let Err(error) = writer.write_frame(frame) {
            tracing::error!(%error, "write WGC shared-memory frame");
        }
    }
}

struct WgcWorkerSink {
    stream: Mutex<io::BufWriter<TcpStream>>,
}

impl FrameSink for WgcWorkerSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        let Ok(mut stream) = self.stream.lock() else {
            return;
        };
        if let Err(error) = write_frame_record(
            &mut *stream,
            frame.data,
            frame.keyframe,
            frame.pts_us,
            frame.capture_host_us,
            frame.send_host_us,
        ) {
            tracing::error!(%error, "write WGC worker frame");
        }
    }
}

fn start_wgc(monitor: Monitor, flags: Arc<CaptureFlags>) -> Result<WgcCaptureControl, String> {
    let thread_flags = Arc::clone(&flags);
    let join = thread::Builder::new()
        .name("opv2-win-capture-wgc".to_string())
        .spawn(move || {
            while !thread_flags.stop.load(Ordering::Relaxed) {
                thread_flags.wgc_closed.store(false, Ordering::Relaxed);
                let settings = Settings::new(
                    monitor,
                    CursorCaptureSettings::WithoutCursor,
                    DrawBorderSettings::WithoutBorder,
                    SecondaryWindowSettings::Default,
                    MinimumUpdateIntervalSettings::Default,
                    DirtyRegionSettings::Default,
                    ColorFormat::Bgra8,
                    Arc::clone(&thread_flags),
                );
                match WgcCapture::start_free_threaded(settings) {
                    Ok(control) => {
                        tracing::info!(
                            fps = thread_flags.fps,
                            "using Windows Graphics Capture (SDR BGRA8 fallback)"
                        );
                        while !thread_flags.stop.load(Ordering::Relaxed)
                            && !thread_flags.wgc_closed.load(Ordering::Relaxed)
                        {
                            thread::sleep(Duration::from_millis(100));
                        }
                        if let Err(error) = control.stop() {
                            tracing::debug!(?error, "control.stop failed");
                        }
                        if thread_flags.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        tracing::warn!("WGC capture closed; retrying");
                        thread_flags.force_keyframe.store(true, Ordering::Relaxed);
                        thread::sleep(Duration::from_secs(1));
                    }
                    Err(error) => {
                        tracing::error!(%error, "start WGC capture failed; retrying");
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
        })
        .map_err(|error| format!("spawn WGC capture thread: {error}"))?;
    Ok(WgcCaptureControl { flags, join })
}

struct WgcCapture {
    flags: Arc<CaptureFlags>,
    state: Option<WgcState>,
    next_emit: Option<Instant>,
}

/// Returns true when a captured frame arriving at `arrived` should be emitted
/// for the requested frame `interval`, using a 20% tolerance so early DWM/WGC
/// wakeups do not miss their slot and drop half the frame rate.
fn should_emit_frame(arrived: Instant, next_emit: Option<Instant>, interval: Duration) -> bool {
    let Some(deadline) = next_emit else {
        return true;
    };
    let tolerance = interval / 5;
    arrived + tolerance >= deadline
}

/// Advances the target emit deadline monotonically after an encoded frame,
/// re-anchoring if the display was idle/static for more than two intervals.
fn advance_emit_deadline(arrived: Instant, next_emit: &mut Option<Instant>, interval: Duration) {
    *next_emit = Some(match *next_emit {
        Some(deadline) if arrived <= deadline + interval.saturating_mul(2) => deadline + interval,
        _ => arrived + interval,
    });
}

/// What the encoder was built with.
///
/// The config is kept alive because a reconfigure block points at it: NVENC
/// re-reads the whole initialise block, so the pointer has to outlive the call.
struct EncoderBuild {
    settings: EncoderSettings,
    codec_guid: Guid,
    preset_guid: Guid,
    tuning: NVencTuningInfo,
    config: Box<NVencConfig>,
}

struct WgcState {
    active: ActiveEncoder,
    settings: EncoderSettings,
    /// Scales the captured monitor frame into the size the viewer negotiated.
    /// The encoder is registered against `converter.encoder_texture`, never
    /// against the raw capture texture: a viewer that asked for 1080p must not
    /// receive the monitor's native size.
    converter: Converter,
    frame_count: u64,
    gop: u64,
}

impl WgcState {
    /// Applies a new frame rate and bitrate without restarting the stream.
    ///
    /// Both flags stay off: a reset drops the reference frames and a forced
    /// IDR is a keyframe, and the point of a mode switch is that a viewer sees
    /// neither.
    fn reconfigure(&mut self, fps: u32, bitrate_bps: u32) -> Result<(), Box<dyn Error>> {
        let fps = fps.max(1);
        match &mut self.active {
            ActiveEncoder::Nvenc { encoder, build, .. } => {
                let Some(build) = build.as_mut() else {
                    return Err("missing NVENC build config".into());
                };
                configure_rate_control(
                    &mut build.config.rc_params,
                    bitrate_bps,
                    fps,
                    build.settings.quality,
                );
                let (ir_period, ir_count) = intra_refresh_params(fps);
                build
                    .config
                    .enable_intra_refresh(&build.codec_guid, ir_period, ir_count);
                let init = InitParams {
                    encode_guid: build.codec_guid.clone(),
                    preset_guid: build.preset_guid.clone(),
                    resolution: [build.settings.width, build.settings.height],
                    aspect_ratio: [build.settings.width, build.settings.height],
                    frame_rate: [fps, 1],
                    tuning_info: build.tuning,
                    buffer_format: NVencBufferFormat::ABGR,
                    encode_config: &mut build.config,
                    enable_ptd: true,
                    max_encoder_resolution: [build.settings.width, build.settings.height],
                };
                encoder
                    .reconfigure(ReconfigureParams {
                        init,
                        reset_encoder: false,
                        force_idr: false,
                    })
                    .map_err(nvenc_error)?;
                build.settings.fps = fps;
                build.settings.bitrate_bps = bitrate_bps;
            }
            ActiveEncoder::WmfHardware(encoder) => {
                encoder.reconfigure(fps, bitrate_bps);
            }
            ActiveEncoder::WmfSoftware { .. } => {
                return Err("software WMF MFT requires rebuild on rate change".into());
            }
        }
        self.settings.fps = fps;
        self.settings.bitrate_bps = bitrate_bps;
        self.gop = encoder_gop(&self.active, fps);
        tracing::info!(fps, bitrate_bps, "encoder reconfigured without a keyframe");
        Ok(())
    }
}

unsafe impl Send for WgcCapture {}
unsafe impl Send for WgcState {}

impl GraphicsCaptureApiHandler for WgcCapture {
    type Flags = Arc<CaptureFlags>;
    type Error = WgcError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            flags: ctx.flags,
            state: None,
            next_emit: None,
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame<'_>,
        capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if self.flags.stop.load(Ordering::Relaxed) {
            capture_control.stop();
            return Ok(());
        }
        // DWM delivers WGC callbacks at the display's native refresh cadence
        // (e.g. 144 Hz / 300 Hz). Comparing arrival time against a phase-locked
        // target deadline with 20% tolerance prevents slightly early wakeups
        // from falling into the next vblank and cutting 60 fps in half.
        let interval = Duration::from_micros(
            1_000_000 / u64::from(self.flags.desired_fps.load(Ordering::Relaxed).max(1)),
        );
        let arrived = Instant::now();
        if !should_emit_frame(arrived, self.next_emit, interval) {
            return Ok(());
        }
        let capture_host_us = host_monotonic_us();
        if self.state.is_none() {
            self.state = Some(initialize_wgc(frame, &self.flags)?);
        }
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        // A Desk/Game switch changes the frame rate and the bitrate; a
        // geometry change needs a new encoder. The decision is in the engine
        // crate so it is tested without a GPU (Phase 3 plan 02 M2).
        let (width, height) = desired_size(&self.flags, frame.width(), frame.height());
        let target = EncoderSettings {
            width,
            height,
            fps: self.flags.desired_fps.load(Ordering::Relaxed).max(1),
            bitrate_bps: self
                .flags
                .desired_bitrate_bps
                .load(Ordering::Relaxed)
                .max(1),
            quality: self.flags.encode_quality,
        };
        match EncoderChange::between(&state.settings, &target) {
            EncoderChange::Nothing => {}
            EncoderChange::Reconfigure { fps, bitrate_bps } => {
                if let Err(error) = state.reconfigure(fps, bitrate_bps) {
                    // A refused reconfigure is not fatal: the stream keeps the
                    // settings it has, and the next change tries again.
                    tracing::warn!(?error, fps, bitrate_bps, "encoder reconfigure refused");
                }
            }
            EncoderChange::Rebuild { reason } => {
                // The input resource is registered at a fixed size and the
                // preset is read at initialisation, so this is the only way.
                // It costs a keyframe, which is why it is not the common case.
                tracing::info!(?reason, width, height, "rebuilding the encoder");
                self.state = None;
                return Ok(());
            }
        }
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        let needs_gpu_sync = matches!(state.active, ActiveEncoder::Nvenc { .. });
        unsafe {
            convert_wgc_frame(
                &state.converter,
                frame.device_context(),
                frame.as_raw_texture(),
                needs_gpu_sync,
            );
        }
        let forced = self.flags.force_keyframe.swap(false, Ordering::Relaxed);
        let keyframe = forced || state.frame_count.is_multiple_of(state.gop);
        let pts_us = capture_host_us.saturating_sub(session_epoch(&self.flags, capture_host_us));
        let frame_count = state.frame_count;
        let width = state.settings.width;
        let height = state.settings.height;
        encode_with_active_encoder(
            &mut state.active,
            &state.converter,
            width,
            height,
            frame_count,
            pts_us,
            keyframe,
            |data, is_key| {
                let send_host_us = host_monotonic_us();
                self.flags.sink.on_encoded(EncodedFrame {
                    data,
                    keyframe: is_key,
                    pts_us,
                    capture_host_us,
                    send_host_us,
                });
            },
        )
        .map_err(|error| -> WgcError { format!("encode WGC frame: {error}").into() })?;
        state.frame_count = state.frame_count.saturating_add(1);
        advance_emit_deadline(arrived, &mut self.next_emit, interval);
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.flags.wgc_closed.store(true, Ordering::Relaxed);
        Ok(())
    }
}

/// The size to encode, from the viewer's request clamped to the source.
///
/// Even, because a 4:2:0 encoder rejects an odd dimension, and never larger
/// than the monitor: a viewer that asked for 1080p on a 1440p monitor must get
/// 1080p, or a 1080p-only hardware decoder rejects the stream outright.
fn desired_size(flags: &CaptureFlags, source_width: u32, source_height: u32) -> (u32, u32) {
    let width = flags
        .desired_width
        .load(Ordering::Relaxed)
        .clamp(2, source_width.max(2))
        & !1;
    let height = flags
        .desired_height
        .load(Ordering::Relaxed)
        .clamp(2, source_height.max(2))
        & !1;
    (width, height)
}

fn initialize_wgc(frame: &Frame<'_>, flags: &CaptureFlags) -> Result<WgcState, WgcError> {
    // Encode the size the viewer negotiated, not the monitor's native size.
    // The session clamps the hello to the source, so this only ever scales
    // down; a viewer that asked for 1080p on a 1440p monitor must get 1080p,
    // or a 1080p-only hardware decoder rejects the stream outright.
    //
    // Ordering that must hold (the Honor TFY-LX1 regression, 2026-11-06):
    // the NVENC session here is created from `desired_width/height` — the
    // negotiated size the session stored before the WGC worker started — and
    // frames are encoded from the converter's output texture at that same
    // size. The capture frame's own width()/height() (the monitor's native
    // size) must never reach the encoder or the SPS/PPS.
    let (width, height) = desired_size(flags, frame.width(), frame.height());
    let fps = flags.fps.max(1);
    let desc = *frame.desc();
    let converter = create_converter(frame.device(), &desc, width, height, None)
        .map_err(|error| -> WgcError { format!("create WGC converter: {error}").into() })?;
    let active = open_active_encoder(
        frame.device(),
        &desc,
        &converter.encoder_texture,
        flags.codec,
        width,
        height,
        fps,
        flags.bitrate_bps,
        flags.encode_quality,
        true,
    )
    .map_err(|error| -> WgcError { format!("init WGC encoder: {error}").into() })?;
    // on_frame_arrived converts and synchronizes this frame immediately
    // before encoding, just as it does for every subsequent frame.
    let gop = encoder_gop(&active, fps);
    Ok(WgcState {
        active,
        settings: EncoderSettings {
            width,
            height,
            fps,
            bitrate_bps: flags.bitrate_bps,
            quality: flags.encode_quality,
        },
        converter,
        frame_count: 0,
        gop,
    })
}

/// Copies one captured monitor frame into the encoder's input texture.
///
/// When the negotiated size equals the monitor size the converter is a plain
/// 1:1 copy; otherwise it scales through the same shader the Desktop
/// Duplication path uses, so both capture backends put the same size on the
/// wire.
///
/// # Safety
/// `context` must belong to the device that created `converter`, and
/// `texture` must be a shader-resource texture of the converter's source size.
unsafe fn convert_wgc_frame(
    converter: &Converter,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    needs_gpu_sync: bool,
) {
    unsafe {
        if converter.direct_copy {
            context.CopyResource(&converter.encoder_texture, texture);
        } else {
            context.CopyResource(&converter.source, texture);
            render_converter(converter, context);
        }
        if needs_gpu_sync {
            sync_encoder_texture(context);
        }
    }
}

/// Frame budgets the NVENC VBV may hold. Without an explicit VBV, NVENC's
/// default buffer let the first frames after an encoder (re)start reach
/// 180-300 KB at 720p and 5-7 Mbps, about ten frame budgets. That burst
/// overflowed the iOS client's receive queues; the reported loss made ABR
/// restart NVENC again, which sent another burst. Two frame budgets keep an
/// IDR to about 70 paced datagrams while still giving it more than a P frame.
/// Seconds between periodic safety IDRs on a healthy connected stream.
/// Connect, reconnect, and unrecoverable loss always trigger an immediate
/// on-demand IDR via `force_keyframe`, so blind 2-second IDRs only inject
/// unnecessary multi-kilobyte Wi-Fi bursts and jitter spikes.
const PERIODIC_IDR_SECONDS: u32 = 30;

const VBV_FRAMES: u32 = 3;

/// VBV size in bits for a CBR stream.
fn vbv_buffer_bits(bitrate_bps: u32, fps: u32) -> u32 {
    (bitrate_bps / fps.max(1)).saturating_mul(VBV_FRAMES).max(1)
}

// nvenc 0.1.0 keeps `vbv_buffer_size` and `vbv_initial_delay` private. They
// are written by position in the `#[repr(C)]` NV_ENC_RC_PARAMS layout:
// version, rateControlMode (C enum), constQP (3 x u32), averageBitRate,
// maxBitRate, vbvBufferSize, vbvInitialDelay. These checks pin that layout at
// compile time against the public fields on either side.
const RC_AVERAGE_BIT_RATE_INDEX: usize = 5;
const RC_MAX_BIT_RATE_INDEX: usize = 6;
const RC_VBV_BUFFER_SIZE_INDEX: usize = 7;
const RC_VBV_INITIAL_DELAY_INDEX: usize = 8;
const RC_FLAGS_INDEX: usize = 9;
const RC_ENABLE_LOOKAHEAD: u32 = 1 << 5;
const RC_ZERO_REORDER_DELAY: u32 = 1 << 9;
const _: () =
    assert!(std::mem::offset_of!(NVencRcParams, average_bit_rate) == RC_AVERAGE_BIT_RATE_INDEX * 4);
const _: () = assert!(std::mem::offset_of!(NVencRcParams, look_ahead_depth) == 90);

/// Preset and tuning for the two encoder profiles.
fn encoder_profile(quality: bool) -> (Guid, NVencTuningInfo) {
    if quality {
        (NV_ENC_PRESET_P6_GUID, NVencTuningInfo::HighQuality)
    } else {
        (NV_ENC_PRESET_P2_GUID, NVencTuningInfo::UltraLowLatency)
    }
}

/// Latency mode is CBR with a two-frame VBV. Quality mode uses VBR: the
/// average stays at the negotiated bitrate, but a complex frame may spend
/// 1.5x it and the VBV holds six frame budgets, so text and I-frames are not
/// quantised flat by a two-frame hard cap.
fn configure_rate_control(rc: &mut NVencRcParams, bitrate_bps: u32, fps: u32, quality: bool) {
    rc.average_bit_rate = bitrate_bps;
    // The synchronous one-surface pipeline must emit each submitted frame.
    // Quality presets may enable lookahead, which returns NeedMoreInput and
    // retains input surfaces; treating that as a failure restarts forever.
    rc.look_ahead_depth = 0;
    let fields = std::ptr::from_mut(rc).cast::<u32>();
    // SAFETY: NV_ENC_RC_PARAMS places its packed flags immediately after the
    // nine u32 slots pinned above; look_ahead_depth pins the trailing layout.
    unsafe {
        let flags = fields.add(RC_FLAGS_INDEX);
        flags.write((flags.read() & !RC_ENABLE_LOOKAHEAD) | RC_ZERO_REORDER_DELAY);
    }
    if quality {
        rc.rate_control_mode = NVencParamsRcMode::VBR;
        let vbv = vbv_buffer_bits(bitrate_bps, fps).saturating_mul(3);
        // SAFETY: `rc` is a live, exclusive NV_ENC_RC_PARAMS. The const asserts
        // above pin the u32 slots, and every index lies inside the struct.
        unsafe {
            fields
                .add(RC_MAX_BIT_RATE_INDEX)
                .write((bitrate_bps / 2).saturating_mul(3).max(bitrate_bps));
            fields.add(RC_VBV_BUFFER_SIZE_INDEX).write(vbv);
            fields.add(RC_VBV_INITIAL_DELAY_INDEX).write(vbv);
        }
        return;
    }
    rc.rate_control_mode = NVencParamsRcMode::CBR;
    let vbv = vbv_buffer_bits(bitrate_bps, fps);
    // SAFETY: as above.
    unsafe {
        fields.add(RC_VBV_BUFFER_SIZE_INDEX).write(vbv);
        fields.add(RC_VBV_INITIAL_DELAY_INDEX).write(vbv);
    }
}

/// NVENC codec GUID for a wire codec id; anything unknown encodes H.264.
fn nvenc_codec_guid(codec: u8) -> Guid {
    match codec {
        WIRE_HEVC => NV_ENC_CODEC_HEVC_GUID,
        WIRE_AV1 => NV_ENC_CODEC_AV1_GUID,
        _ => NV_ENC_CODEC_H264_GUID,
    }
}

/// Asks the NVENC driver which codecs the primary GPU can hardware-encode.
///
/// This is a capability query, not a GPU name list: NVENC only lists a codec
/// when the installed GPU and driver can run it. H.264 is always reported so a
/// host with a broken probe still serves the universal fallback.
pub fn probe_hardware_encoders() -> CodecSet {
    let mut set = CodecSet::EMPTY.with(Codec::H264);
    match query_nvenc_codecs() {
        Ok(supported) => {
            for (codec, guid) in [
                (Codec::Hevc, NV_ENC_CODEC_HEVC_GUID),
                (Codec::Av1, NV_ENC_CODEC_AV1_GUID),
            ] {
                if supported.contains(&guid) {
                    set = set.with(codec);
                }
            }
        }
        Err(error) => {
            tracing::debug!(%error, "NVENC capability probe unavailable; checking WMF hardware MFTs");
        }
    }
    let wmf_hw = crate::wmf::probe_wmf_hardware_codecs();
    for codec in [Codec::H264, Codec::Hevc, Codec::Av1] {
        if wmf_hw.contains(codec) {
            set = set.with(codec);
        }
    }
    tracing::info!(
        h264 = set.contains(Codec::H264),
        hevc = set.contains(Codec::Hevc),
        av1 = set.contains(Codec::Av1),
        "Windows hardware encoders"
    );
    set
}

fn query_nvenc_codecs() -> Result<Vec<Guid>, Box<dyn Error>> {
    // Enumerate all DXGI adapters so hybrid laptops (iGPU on adapter 0, NVIDIA dGPU on adapter 1)
    // still discover NVENC capabilities.
    if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        let mut index = 0u32;
        while let Ok(adapter) = unsafe { factory.EnumAdapters1(index) } {
            index = index.saturating_add(1);
            let adapter_base: IDXGIAdapter = adapter.into();
            let mut device = None;
            let created = unsafe {
                D3D11CreateDevice(
                    Some(&adapter_base),
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&raw mut device),
                    None,
                    None,
                )
            };
            if created.is_ok()
                && let Some(device) = device
                && let Ok(session) = Session::<nvenc::session::NeedsConfig>::open_dx(&device)
                && let Ok(guids) = session.get_encode_codecs()
            {
                return Ok(guids.into_vec());
            }
        }
    }
    let mut device = None;
    // SAFETY: `device` is a live out-pointer for the call's duration.
    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&raw mut device),
            None,
            None,
        )
    }?;
    let device = device.ok_or("D3D11 did not create a device")?;
    let session: Session<nvenc::session::NeedsConfig> =
        Session::open_dx(&device).map_err(nvenc_error)?;
    let guids = session.get_encode_codecs().map_err(nvenc_error)?;
    Ok(guids.into_vec())
}

struct Converter {
    source: ID3D11Texture2D,
    encoder_texture: ID3D11Texture2D,
    direct_copy: bool,
    source_view: ID3D11ShaderResourceView,
    target_view: ID3D11RenderTargetView,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    viewport: D3D11_VIEWPORT,
}

enum ActiveEncoder {
    Nvenc {
        encoder: Encoder,
        registered: RegisteredResource,
        bitstream: BitStream,
        build: Option<EncoderBuild>,
    },
    WmfHardware(crate::wmf::WmfHardwareEncoder),
    WmfSoftware {
        encoder: crate::wmf::WmfH264Encoder,
        staging_texture: ID3D11Texture2D,
        staging_scratch: Vec<u8>,
    },
}

struct EncoderState {
    active: ActiveEncoder,
    converter: Converter,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    fps: u32,
    frame_count: u64,
    gop: u64,
    last_encoded_capture_us: Option<u64>,
    last_copied_capture_us: Option<u64>,
    last_log: Instant,
    captured_since_log: u64,
    encoded_since_log: u64,
    encode_us_since_log: u64,
}

/// One viewer's NVENC session on the shared desktop duplication.
struct SessionPipeline {
    flags: Arc<CaptureFlags>,
    released: Arc<AtomicBool>,
    state: Option<EncoderState>,
    previous_acquisition_us: Option<u64>,
    last_restart_attempt: Option<Instant>,
    /// After an encoder failure, wait before rebuilding so a persistent error
    /// cannot spin NVENC session creation at frame rate.
    retry_after: Option<Instant>,
}

impl SessionPipeline {
    fn new(flags: Arc<CaptureFlags>, released: Arc<AtomicBool>) -> Self {
        Self {
            flags,
            released,
            state: None,
            previous_acquisition_us: None,
            last_restart_attempt: None,
            retry_after: None,
        }
    }

    fn reset_after_capture_loss(&mut self) {
        self.state = None;
        self.previous_acquisition_us = None;
        self.flags.force_keyframe.store(true, Ordering::Relaxed);
    }

    fn fail(&mut self, error: &dyn std::fmt::Display) {
        tracing::warn!(%error, "viewer encoder failed; rebuilding its NVENC session");
        self.state = None;
        self.flags.force_keyframe.store(true, Ordering::Relaxed);
        self.retry_after = Some(Instant::now() + Duration::from_secs(1));
    }
}

impl Drop for SessionPipeline {
    fn drop(&mut self) {
        // Encoder resources go first (field order), then wake `stop()`.
        self.state = None;
        self.released.store(true, Ordering::Release);
    }
}

/// What every viewer's pipeline needs from the shared duplication.
struct SharedSource<'a> {
    device: &'a ID3D11Device,
    desc: &'a D3D11_TEXTURE2D_DESC,
    /// Latest desktop frame, so a viewer that joins an idle desktop still gets
    /// a picture (Desktop Duplication only delivers changes).
    last_frame: Option<&'a ID3D11Texture2D>,
}

impl SessionPipeline {
    fn step(
        &mut self,
        source: Option<&SharedSource<'_>>,
        frame: Option<&windows_capture::dxgi_duplication_api::DxgiDuplicationFrame<'_>>,
        capture_host_us: u64,
    ) -> Result<(), Box<dyn Error>> {
        if self.retry_after.is_some_and(|at| Instant::now() < at) {
            return Ok(());
        }
        self.retry_after = None;
        let flags = Arc::clone(&self.flags);
        let flags = &*flags;
        let desired_fps = flags.desired_fps.load(Ordering::Relaxed).clamp(1, 240);
        let frame_interval_us = 1_000_000 / u64::from(desired_fps);

        // ABR/client controls update these atomics from the TCP reader thread.
        // Rebuilding the NVENC session is the only way the current nvenc
        // wrapper can change bitrate, resolution, or frame rate on Windows.
        // Keep the previously converted source texture so a static desktop
        // continues streaming immediately instead of going black until the
        // next desktop update.
        let desired_width = flags.desired_width.load(Ordering::Relaxed).max(2) & !1;
        let desired_height = flags.desired_height.load(Ordering::Relaxed).max(2) & !1;
        let desired_bitrate = flags.desired_bitrate_bps.load(Ordering::Relaxed);
        if let Some(current) = self.state.as_ref() {
            let resolution_changed =
                current.width != desired_width || current.height != desired_height;
            let fps_changed = current.fps != desired_fps;
            // Damp bitrate adjustments: minor fluctuations (< 20%) are absorbed by NVENC rate control / VBV
            // without incurring full encoder teardown and keyframe bursts that cause visible stutter.
            let bitrate_diff = current.bitrate_bps.abs_diff(desired_bitrate);
            let bitrate_significantly_changed = bitrate_diff > (current.bitrate_bps / 5);
            let changed = resolution_changed || fps_changed || bitrate_significantly_changed;
            if changed
                && self
                    .last_restart_attempt
                    .is_none_or(|last| last.elapsed() >= Duration::from_millis(600))
            {
                self.last_restart_attempt = Some(Instant::now());
                if let Some(source) = source {
                    let reused_source = if current.converter.direct_copy {
                        current.converter.encoder_texture.clone()
                    } else {
                        current.converter.source.clone()
                    };
                    match initialize_encoder(
                        source.device,
                        source.desc,
                        desired_fps,
                        flags.codec,
                        desired_width,
                        desired_height,
                        desired_bitrate,
                        Some(&reused_source),
                        flags.encode_quality,
                    ) {
                        Ok(mut next) => {
                            if let Ok(context) = unsafe { source.device.GetImmediateContext() } {
                                render_converter(&next.converter, &context);
                                sync_encoder_texture(&context);
                            }
                            next.last_encoded_capture_us = Some(capture_host_us);
                            next.last_copied_capture_us = Some(capture_host_us);
                            flags.force_keyframe.store(true, Ordering::Relaxed);
                            tracing::info!(
                                width = next.width,
                                height = next.height,
                                bitrate_bps = next.bitrate_bps,
                                fps = next.fps,
                                "NVENC reconfigured by client/ABR control"
                            );
                            self.state = Some(next);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "NVENC reconfigure failed; keeping current encoder");
                        }
                    }
                }
            }
        }

        let Some(frame) = frame else {
            // Desktop Duplication only produces a frame when the desktop
            // changes. Re-encode the last texture at the target cadence so a
            // static desktop still streams instead of freezing after one frame.
            if self.state.is_none()
                && let Some(source) = source
                && let Some(last) = source.last_frame
            {
                // A viewer joining an idle desktop: seed from the
                // newest captured frame instead of waiting for a change.
                let mut state = initialize_encoder(
                    source.device,
                    source.desc,
                    desired_fps,
                    flags.codec,
                    desired_width,
                    desired_height,
                    desired_bitrate,
                    None,
                    flags.encode_quality,
                )?;
                if let Ok(context) = unsafe { source.device.GetImmediateContext() } {
                    copy_texture_to_encoder(&mut state, &context, last);
                }
                self.state = Some(state);
            }
            if let Some(state) = self.state.as_mut() {
                let due = state
                    .last_encoded_capture_us
                    .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us);
                if due {
                    state.last_encoded_capture_us = Some(capture_host_us);
                    encode_and_send(state, flags, capture_host_us)?;
                }
            }
            return Ok(());
        };

        let Some(source) = source else {
            return Ok(());
        };
        if self.state.is_none() {
            self.state = Some(initialize_encoder(
                source.device,
                source.desc,
                desired_fps,
                flags.codec,
                desired_width,
                desired_height,
                desired_bitrate,
                None,
                flags.encode_quality,
            )?);
        }
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        let acquisition_gap_us = self
            .previous_acquisition_us
            .map_or(0, |previous| capture_host_us.saturating_sub(previous));
        self.previous_acquisition_us = Some(capture_host_us);
        state.captured_since_log = state.captured_since_log.saturating_add(1);
        let encode_due = state
            .last_encoded_capture_us
            .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us);
        // Keep the encoder input at the newest desktop frame even when this
        // acquisition is not due for encoding. On 70 Hz desktops the next frame
        // can always arrive just under the 60 Hz deadline; skipping the copy
        // here leaves NVENC re-encoding a single stale frame forever. Copy at
        // most slightly faster than the encode cadence so a 300 Hz desktop does
        // not turn into a 300 Hz GPU copy loop.
        let copy_due = state
            .last_copied_capture_us
            .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us * 3 / 4);
        if copy_due || encode_due {
            state.last_copied_capture_us = Some(capture_host_us);
            copy_texture_to_encoder(state, frame.device_context(), frame.texture());
        }
        if !encode_due {
            return Ok(());
        }
        state.last_encoded_capture_us = Some(capture_host_us);

        // The caller keeps the duplication frame alive until every viewer has
        // consumed its copy; releasing it first can let the GPU copy race with
        // DXGI recycling the source and produce a black frame.
        encode_and_send(state, flags, capture_host_us)?;
        // Duplication can wake only when the desktop changes (for example at
        // 60 Hz on a static test desktop). If the acquisition gap is longer than
        // 1.5 frame intervals, encode a duplicate with the next frame's PTS so
        // the stream still reaches the negotiated rate.
        if acquisition_gap_us > frame_interval_us * 3 / 2 {
            encode_and_send(
                state,
                flags,
                capture_host_us.saturating_add(frame_interval_us),
            )?;
            state.last_encoded_capture_us = Some(capture_host_us);
        }
        Ok(())
    }
}

fn create_last_frame_texture(
    device: &ID3D11Device,
    desc: &D3D11_TEXTURE2D_DESC,
) -> Option<ID3D11Texture2D> {
    let mut create = *desc;
    create.BindFlags = 0;
    create.Usage = D3D11_USAGE_DEFAULT;
    create.CPUAccessFlags = 0;
    create.MiscFlags = 0;
    let mut texture = None;
    let created =
        unsafe { device.CreateTexture2D(&raw const create, None, Some(&raw mut texture)) };
    if let Err(error) = created {
        tracing::warn!(%error, "last-frame texture unavailable; late joiners wait for a desktop change");
        return None;
    }
    texture
}

fn capture_loop(
    monitor: Monitor,
    hub: &CaptureHub,
    pipelines: &mut Vec<SessionPipeline>,
) -> Result<(), Box<dyn Error>> {
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|error| -> Box<dyn Error> { format!("DXGI duplication: {error:?}").into() })?;
    let mut source_device: Option<ID3D11Device> = None;
    let mut source_desc: Option<D3D11_TEXTURE2D_DESC> = None;
    let mut last_frame: Option<ID3D11Texture2D> = None;
    let mut timeouts_since_log = 0u64;
    let mut acquired_since_log = 0u64;
    let mut last_acquire_log = Instant::now();

    loop {
        if sync_sessions(hub, pipelines) {
            return Ok(());
        }
        // Wake in time for the fastest active viewer without busy-spinning a CPU
        // core at 100% when the desktop is idle.
        let min_interval_ms = pipelines
            .iter()
            .map(|p| 1_000u32 / p.flags.desired_fps.load(Ordering::Relaxed).clamp(1, 240))
            .min()
            .unwrap_or(16);
        let timeout_ms = (min_interval_ms / 2).clamp(1, 8);
        let acquired = match dup.acquire_next_frame(timeout_ms) {
            Ok(frame) => {
                acquired_since_log = acquired_since_log.saturating_add(1);
                Some(frame)
            }
            Err(windows_capture::dxgi_duplication_api::Error::Timeout) => {
                timeouts_since_log = timeouts_since_log.saturating_add(1);
                None
            }
            Err(error) => return Err(format!("acquire frame: {error:?}").into()),
        };

        let capture_host_us = host_monotonic_us();
        if last_acquire_log.elapsed() >= Duration::from_secs(1) {
            tracing::debug!(
                acquired = acquired_since_log,
                timeouts = timeouts_since_log,
                "DXGI duplication frames"
            );
            timeouts_since_log = 0;
            acquired_since_log = 0;
            last_acquire_log = Instant::now();
        }

        if let Some(frame) = acquired.as_ref() {
            if !ACQUIRED_DUMPED.swap(true, Ordering::Relaxed) {
                dump_texture_once(frame.texture(), frame.device_context(), "acquired", 0);
            }
            if source_device.is_none() {
                source_device = Some(frame.device().clone());
                source_desc = Some(*frame.texture_desc());
                last_frame = create_last_frame_texture(frame.device(), frame.texture_desc());
            }
            if !pipelines.is_empty()
                && let Some(last) = last_frame.as_ref()
            {
                unsafe {
                    frame.device_context().CopyResource(last, frame.texture());
                }
                if !LAST_FRAME_DUMPED.swap(true, Ordering::Relaxed) {
                    dump_texture_once(last, frame.device_context(), "last", 0);
                }
            }
        }

        let source = match (source_device.as_ref(), source_desc.as_ref()) {
            (Some(device), Some(desc)) => Some(SharedSource {
                device,
                desc,
                last_frame: last_frame.as_ref(),
            }),
            _ => None,
        };
        for pipeline in pipelines.iter_mut() {
            if let Err(error) = pipeline.step(source.as_ref(), acquired.as_ref(), capture_host_us) {
                pipeline.fail(&error);
            }
        }
        drop(acquired);
    }
}

fn copy_texture_to_encoder(
    state: &mut EncoderState,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) {
    unsafe {
        if state.converter.direct_copy {
            context.CopyResource(&state.converter.encoder_texture, texture);
        } else {
            context.CopyResource(&state.converter.source, texture);
            dump_texture_once(
                &state.converter.source,
                context,
                "source",
                state.frame_count,
            );
            render_converter(&state.converter, context);
        }
        if matches!(state.active, ActiveEncoder::Nvenc { .. }) {
            sync_encoder_texture(context);
        }
    }
    dump_texture_once(
        &state.converter.encoder_texture,
        context,
        "encoder",
        state.frame_count,
    );
}

/// Rig diagnostic: `OYNA_DUMP_FRAME=<path>` writes the first source and
/// encoder textures as raw BGRA so capture and NVENC can be checked separately.
fn dump_texture_once(
    texture: &ID3D11Texture2D,
    context: &ID3D11DeviceContext,
    tag: &str,
    frame_count: u64,
) {
    if frame_count != 0 {
        return;
    }
    let Some(path) = std::env::var_os("OYNA_DUMP_FRAME") else {
        return;
    };
    let path = std::path::PathBuf::from(path).with_extension(tag);
    unsafe {
        let mut desc = std::mem::zeroed::<D3D11_TEXTURE2D_DESC>();
        texture.GetDesc(&raw mut desc);
        let mut staging_desc = desc;
        staging_desc.Usage = D3D11_USAGE_STAGING;
        staging_desc.BindFlags = 0;
        staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        staging_desc.MiscFlags = 0;
        let Ok(device) = context.GetDevice() else {
            return;
        };
        let mut staging = None;
        if device
            .CreateTexture2D(&raw const staging_desc, None, Some(&raw mut staging))
            .is_err()
        {
            return;
        }
        let Some(staging) = staging else { return };
        context.CopyResource(&staging, texture);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&raw mut mapped))
            .is_err()
        {
            return;
        }
        let row_pitch = mapped.RowPitch as usize;
        let height = desc.Height as usize;
        let width = desc.Width as usize;
        let bytes = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), row_pitch * height);
        let mut out = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            out.extend_from_slice(&bytes[row * row_pitch..row * row_pitch + width * 4]);
        }
        context.Unmap(&staging, 0);
        if let Err(error) = std::fs::write(&path, &out) {
            tracing::warn!(?error, ?path, "could not write the frame dump");
        } else {
            tracing::info!(?path, width, height, "wrote the first capture texture");
        }
    }
}

/// Scales the converter's source texture directly into its encoder texture.
fn render_converter(converter: &Converter, context: &ID3D11DeviceContext) {
    unsafe {
        context.OMSetRenderTargets(
            Some(std::slice::from_ref(&Some(converter.target_view.clone()))),
            None,
        );
        context.RSSetViewports(Some(std::slice::from_ref(&converter.viewport)));
        context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context.RSSetState(Some(&converter.rasterizer));
        context.VSSetShader(&converter.vertex, None);
        context.PSSetShader(&converter.pixel, None);
        context.PSSetShaderResources(
            0,
            Some(std::slice::from_ref(&Some(converter.source_view.clone()))),
        );
        context.PSSetSamplers(
            0,
            Some(std::slice::from_ref(&Some(converter.sampler.clone()))),
        );
        context.Draw(3, 0);
    }
}

/// Submits the GPU copy/scale commands before NVENC maps the texture or the
/// capture frame is recycled. Because NVENC shares this `ID3D11Device`, WDDM
/// fences the encoder's read behind the immediate context on the GPU without a
/// CPU `D3D11_QUERY_EVENT` spin-wait.
fn sync_encoder_texture(context: &ID3D11DeviceContext) {
    unsafe {
        context.Flush();
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_with_active_encoder(
    active: &mut ActiveEncoder,
    converter: &Converter,
    width: u32,
    height: u32,
    frame_count: u64,
    pts_us: u64,
    keyframe: bool,
    on_encoded: impl FnOnce(&[u8], bool),
) -> Result<usize, Box<dyn Error>> {
    match active {
        ActiveEncoder::Nvenc {
            encoder,
            registered,
            bitstream,
            ..
        } => {
            let pic_type = if keyframe {
                NVencPicType::IDR
            } else {
                NVencPicType::P
            };
            encoder
                .encode_picture(
                    registered,
                    bitstream,
                    usize::try_from(frame_count).unwrap_or(usize::MAX),
                    pts_us,
                    NVencBufferFormat::ABGR,
                    NVencPicStruct::Frame,
                    pic_type,
                    None,
                )
                .map_err(nvenc_error)?;
            let lock = bitstream.try_lock(true).map_err(nvenc_error)?;
            let slice = lock.as_slice();
            let len = slice.len();
            on_encoded(slice, keyframe);
            drop(lock);
            Ok(len)
        }
        ActiveEncoder::WmfHardware(encoder) => {
            let (slice, is_key) = encoder.encode_d3d11(pts_us, keyframe)?;
            let len = slice.len();
            on_encoded(slice, is_key);
            Ok(len)
        }
        ActiveEncoder::WmfSoftware {
            encoder,
            staging_texture,
            staging_scratch,
        } => {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: Copies `encoder_texture` to CPU-readable `staging_texture` and reads rows within bounds.
            unsafe {
                let context = converter.source.GetDevice()?.GetImmediateContext()?;
                context.CopyResource(&*staging_texture, &converter.encoder_texture);
                context.Map(&*staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let row_pitch = mapped.RowPitch as usize;
                let height = height as usize;
                let width = width as usize;
                let bgra_slice =
                    std::slice::from_raw_parts(mapped.pData.cast::<u8>(), row_pitch * height);
                let encode_res = if row_pitch == width * 4 {
                    encoder.encode(bgra_slice, pts_us, keyframe)
                } else {
                    let needed = width * height * 4;
                    if staging_scratch.len() < needed {
                        staging_scratch.resize(needed, 0);
                    }
                    for row in 0..height {
                        let src_start = row * row_pitch;
                        let dst_start = row * width * 4;
                        staging_scratch[dst_start..dst_start + width * 4]
                            .copy_from_slice(&bgra_slice[src_start..src_start + width * 4]);
                    }
                    encoder.encode(&staging_scratch[..needed], pts_us, keyframe)
                };
                context.Unmap(&*staging_texture, 0);
                let (bytes, is_key) = encode_res?;
                let len = bytes.len();
                on_encoded(&bytes, is_key);
                Ok(len)
            }
        }
    }
}

fn encode_and_send(
    state: &mut EncoderState,
    flags: &CaptureFlags,
    capture_host_us: u64,
) -> Result<(), Box<dyn Error>> {
    let forced = flags.force_keyframe.swap(false, Ordering::Relaxed);
    let keyframe = forced || state.frame_count.is_multiple_of(state.gop);
    let pts_us = capture_host_us.saturating_sub(session_epoch(flags, capture_host_us));
    let encode_start = Instant::now();
    let width = state.width;
    let height = state.height;
    let frame_count = state.frame_count;

    let frame_bytes = encode_with_active_encoder(
        &mut state.active,
        &state.converter,
        width,
        height,
        frame_count,
        pts_us,
        keyframe,
        |data, is_key| {
            let send_host_us = host_monotonic_us();
            flags.sink.on_encoded(EncodedFrame {
                data,
                keyframe: is_key,
                pts_us,
                capture_host_us,
                send_host_us,
            });
        },
    )?;

    let encode_us = u64::try_from(encode_start.elapsed().as_micros()).unwrap_or(u64::MAX);
    state.encode_us_since_log = state.encode_us_since_log.saturating_add(encode_us);
    state.encoded_since_log = state.encoded_since_log.saturating_add(1);
    if state.last_log.elapsed() >= Duration::from_secs(1) {
        let elapsed = state.last_log.elapsed().as_secs_f64();
        tracing::info!(
            capture_fps = state.captured_since_log as f64 / elapsed,
            encode_fps = state.encoded_since_log as f64 / elapsed,
            encode_ms =
                state.encode_us_since_log as f64 / 1_000.0 / state.encoded_since_log.max(1) as f64,
            frame_bytes,
            "capture"
        );
        state.last_log = Instant::now();
        state.captured_since_log = 0;
        state.encoded_since_log = 0;
        state.encode_us_since_log = 0;
    }
    state.frame_count = state.frame_count.saturating_add(1);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn open_active_encoder(
    device: &ID3D11Device,
    source_desc: &D3D11_TEXTURE2D_DESC,
    encoder_texture: &ID3D11Texture2D,
    codec: u8,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    encode_quality: bool,
    keep_nvenc_build: bool,
) -> Result<ActiveEncoder, Box<dyn Error>> {
    let codec_guid = nvenc_codec_guid(codec);
    if let Ok(session) = Session::<nvenc::session::NeedsConfig>::open_dx(device) {
        let (preset_guid, tuning) = encoder_profile(encode_quality);
        let (session, mut config) = session
            .get_encode_preset_config_ex(codec_guid.clone(), preset_guid, tuning)
            .map_err(nvenc_error)?;
        let (preset_guid, tuning) = encoder_profile(encode_quality);
        let fps_val = fps.max(1);
        let (ir_period, ir_count) = intra_refresh_params(fps_val);
        config
            .preset_cfg
            .enable_intra_refresh(&codec_guid, ir_period, ir_count);
        config.preset_cfg.frame_interval_p = 1;
        configure_rate_control(
            &mut config.preset_cfg.rc_params,
            bitrate_bps,
            fps_val,
            encode_quality,
        );
        let init = InitParams {
            encode_guid: codec_guid.clone(),
            preset_guid: preset_guid.clone(),
            resolution: [width, height],
            aspect_ratio: [width, height],
            frame_rate: [fps_val, 1],
            tuning_info: tuning,
            buffer_format: NVencBufferFormat::ABGR,
            encode_config: &mut config.preset_cfg,
            enable_ptd: true,
            max_encoder_resolution: [width, height],
        };
        let encoder = session.init_encoder(init).map_err(nvenc_error)?;
        let registered = encoder
            .register_resource_dx11(encoder_texture, NVencBufferFormat::ABGR, 0)
            .map_err(nvenc_error)?;
        let bitstream = encoder.create_bitstream_buffer().map_err(nvenc_error)?;
        let build = keep_nvenc_build.then(|| EncoderBuild {
            settings: EncoderSettings {
                width,
                height,
                fps: fps_val,
                bitrate_bps,
                quality: encode_quality,
            },
            codec_guid,
            preset_guid,
            tuning,
            config: Box::new(config.preset_cfg),
        });
        return Ok(ActiveEncoder::Nvenc {
            encoder,
            registered,
            bitstream,
            build,
        });
    }

    match crate::wmf::WmfHardwareEncoder::new(
        device,
        encoder_texture,
        codec,
        width,
        height,
        fps,
        bitrate_bps,
    ) {
        Ok(hw_mft) => {
            tracing::info!(
                codec,
                width,
                height,
                "using zero-copy WMF hardware MFT encoder"
            );
            return Ok(ActiveEncoder::WmfHardware(hw_mft));
        }
        Err(hw_err) => {
            tracing::info!(
                %hw_err,
                "WMF hardware MFT unavailable on this GPU; falling back to software H.264 MFT"
            );
        }
    }

    let mut staging_desc = *source_desc;
    staging_desc.Width = width;
    staging_desc.Height = height;
    staging_desc.MipLevels = 1;
    staging_desc.ArraySize = 1;
    staging_desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    staging_desc.SampleDesc.Count = 1;
    staging_desc.SampleDesc.Quality = 0;
    staging_desc.Usage = D3D11_USAGE_STAGING;
    staging_desc.BindFlags = 0;
    staging_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    staging_desc.MiscFlags = 0;
    let mut staging_texture = None;
    // SAFETY: `device` is live and `staging_desc` is a valid D3D11 staging texture descriptor.
    unsafe {
        device.CreateTexture2D(
            &raw const staging_desc,
            None,
            Some(&raw mut staging_texture),
        )?;
    }
    let staging_texture = staging_texture.ok_or("Failed to create WMF staging texture")?;
    let encoder = crate::wmf::WmfH264Encoder::new(width, height, fps, bitrate_bps)?;
    Ok(ActiveEncoder::WmfSoftware {
        encoder,
        staging_texture,
        staging_scratch: Vec::new(),
    })
}

#[allow(clippy::too_many_arguments)]
fn initialize_encoder(
    device: &ID3D11Device,
    source_desc: &D3D11_TEXTURE2D_DESC,
    fps: u32,
    codec: u8,
    width: u32,
    height: u32,
    bitrate_bps: u32,
    reuse_source: Option<&ID3D11Texture2D>,
    encode_quality: bool,
) -> Result<EncoderState, Box<dyn Error>> {
    let width = width.max(2) & !1;
    let height = height.max(2) & !1;
    let converter = create_converter(device, source_desc, width, height, reuse_source)?;
    let active = open_active_encoder(
        device,
        source_desc,
        &converter.encoder_texture,
        codec,
        width,
        height,
        fps,
        bitrate_bps,
        encode_quality,
        false,
    )?;

    let gop = encoder_gop(&active, fps);
    Ok(EncoderState {
        active,
        converter,
        width,
        height,
        bitrate_bps,
        fps,
        frame_count: 0,
        gop,
        last_encoded_capture_us: None,
        last_copied_capture_us: None,
        last_log: Instant::now(),
        captured_since_log: 0,
        encoded_since_log: 0,
        encode_us_since_log: 0,
    })
}

fn create_converter(
    device: &ID3D11Device,
    source_desc: &D3D11_TEXTURE2D_DESC,
    width: u32,
    height: u32,
    reuse_source: Option<&ID3D11Texture2D>,
) -> Result<Converter, Box<dyn Error>> {
    if source_desc.Format != DXGI_FORMAT_R16G16B16A16_FLOAT
        && source_desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
    {
        return Err(format!(
            "unsupported desktop capture format {:?}",
            source_desc.Format
        )
        .into());
    }
    let mut source_texture = None;
    let mut source_shader_view = None;
    let mut target_render_view = None;
    let mut vertex_shader = None;
    let mut pixel_shader = None;
    let mut sampler = None;
    let mut rasterizer = None;
    unsafe {
        let source_texture = if let Some(reused) = reuse_source {
            reused.clone()
        } else {
            let mut source_create = *source_desc;
            source_create.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
            source_create.Usage = D3D11_USAGE_DEFAULT;
            source_create.CPUAccessFlags = 0;
            source_create.MiscFlags = 0;
            device
                .CreateTexture2D(
                    &raw const source_create,
                    None,
                    Some(&raw mut source_texture),
                )
                .map_err(|error| -> Box<dyn Error> {
                    format!("create FP16 source: {error}").into()
                })?;
            source_texture.ok_or_else(|| -> Box<dyn Error> {
                "D3D11 did not create the conversion source"
                    .to_string()
                    .into()
            })?
        };
        device
            .CreateShaderResourceView(&source_texture, None, Some(&raw mut source_shader_view))
            .map_err(|error| -> Box<dyn Error> { format!("create source SRV: {error}").into() })?;
        let source_view = source_shader_view
            .take()
            .ok_or_else(|| -> Box<dyn Error> { "D3D11 did not create the source SRV".into() })?;

        let mut encoder_texture = None;
        let encoder_create = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        device
            .CreateTexture2D(
                &raw const encoder_create,
                None,
                Some(&raw mut encoder_texture),
            )
            .map_err(|error| -> Box<dyn Error> {
                format!("create BGRA8 encoder input: {error}").into()
            })?;
        let encoder_texture = encoder_texture.ok_or_else(|| -> Box<dyn Error> {
            "D3D11 did not create the encoder input".to_string().into()
        })?;
        device
            .CreateRenderTargetView(&encoder_texture, None, Some(&raw mut target_render_view))
            .map_err(|error| -> Box<dyn Error> { format!("create target RTV: {error}").into() })?;
        let target_view = target_render_view
            .take()
            .ok_or_else(|| -> Box<dyn Error> { "D3D11 did not create the target RTV".into() })?;

        let shaders = cached_converter_shaders()?;
        device
            .CreateVertexShader(&shaders.vertex, None, Some(&raw mut vertex_shader))
            .map_err(|error| -> Box<dyn Error> {
                format!("create vertex shader: {error}").into()
            })?;
        device
            .CreatePixelShader(&shaders.pixel, None, Some(&raw mut pixel_shader))
            .map_err(|error| -> Box<dyn Error> {
                format!("create pixel shader: {error}").into()
            })?;

        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        device
            .CreateSamplerState(&raw const sampler_desc, Some(&raw mut sampler))
            .map_err(|error| -> Box<dyn Error> { format!("create sampler: {error}").into() })?;

        let rasterizer_desc = D3D11_RASTERIZER_DESC {
            FillMode: D3D11_FILL_SOLID,
            CullMode: D3D11_CULL_NONE,
            FrontCounterClockwise: false.into(),
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: true.into(),
            ScissorEnable: false.into(),
            MultisampleEnable: false.into(),
            AntialiasedLineEnable: false.into(),
        };
        device
            .CreateRasterizerState(&raw const rasterizer_desc, Some(&raw mut rasterizer))
            .map_err(|error| -> Box<dyn Error> { format!("create rasterizer: {error}").into() })?;

        Ok(Converter {
            source: source_texture,
            encoder_texture,
            direct_copy: source_desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                && source_desc.Width == width
                && source_desc.Height == height,
            source_view,
            target_view,
            vertex: vertex_shader.ok_or_else(|| -> Box<dyn Error> {
                "D3D11 did not create the vertex shader".into()
            })?,
            pixel: pixel_shader.ok_or_else(|| -> Box<dyn Error> {
                "D3D11 did not create the pixel shader".into()
            })?,
            sampler: sampler
                .ok_or_else(|| -> Box<dyn Error> { "D3D11 did not create the sampler".into() })?,
            rasterizer: rasterizer.ok_or_else(|| -> Box<dyn Error> {
                "D3D11 did not create the rasterizer".into()
            })?,
            viewport: D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            },
        })
    }
}

const SHADER_SOURCE: &str = r"
struct VSOut { float4 pos : SV_POSITION; float2 uv : TEXCOORD0; };
VSOut VSMain(uint id : SV_VertexID) {
    float2 p = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(p * 2.0 - 1.0, 0.0, 1.0);
    o.uv = float2(p.x, 1.0 - p.y);
    return o;
}
Texture2D<float4> Source : register(t0);
SamplerState Sample : register(s0);
float4 PSMain(VSOut i) : SV_Target {
    float4 color = Source.Sample(Sample, i.uv);
    return float4(saturate(color.rgb), 1.0);
}
";

struct CompiledShaders {
    vertex: Vec<u8>,
    pixel: Vec<u8>,
}

static CONVERTER_SHADERS: OnceLock<Result<CompiledShaders, String>> = OnceLock::new();

fn prepare_converter() {
    if CONVERTER_SHADERS.get().is_some() {
        return;
    }
    if let Err(error) = thread::Builder::new()
        .name("oyna-prepare-converter".into())
        .spawn(|| {
            if let Err(error) = cached_converter_shaders() {
                tracing::debug!(%error, "video converter shaders unavailable");
            }
        })
    {
        tracing::debug!(%error, "shader compilation deferred to first frame");
    }
}

fn cached_converter_shaders() -> Result<&'static CompiledShaders, Box<dyn Error>> {
    let cached = CONVERTER_SHADERS.get_or_init(|| {
        // SAFETY: `SHADER_SOURCE`, entry points, and shader targets are valid static strings.
        unsafe {
            let vertex_blob = compile_shader(SHADER_SOURCE, "VSMain", "vs_5_0")
                .map_err(|error| error.to_string())?;
            let pixel_blob = compile_shader(SHADER_SOURCE, "PSMain", "ps_5_0")
                .map_err(|error| error.to_string())?;
            let vertex = std::slice::from_raw_parts(
                vertex_blob.GetBufferPointer().cast::<u8>(),
                vertex_blob.GetBufferSize(),
            )
            .to_vec();
            let pixel = std::slice::from_raw_parts(
                pixel_blob.GetBufferPointer().cast::<u8>(),
                pixel_blob.GetBufferSize(),
            )
            .to_vec();
            Ok(CompiledShaders { vertex, pixel })
        }
    });
    match cached {
        Ok(shaders) => Ok(shaders),
        Err(err) => Err(err.clone().into()),
    }
}

unsafe fn compile_shader(
    source: &str,
    entry: &str,
    target: &str,
) -> Result<ID3DBlob, Box<dyn Error>> {
    let entry = std::ffi::CString::new(entry)?;
    let target = std::ffi::CString::new(target)?;
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: `source`, `entry` and `target` outlive the call; the out-pointers are valid.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            None,
            None,
            None,
            PCSTR::from_raw(entry.as_ptr().cast()),
            PCSTR::from_raw(target.as_ptr().cast()),
            0,
            0,
            &mut blob,
            Some(&mut errors),
        )
    }
    .map_err(|error| -> Box<dyn Error> {
        let message = errors.map_or_else(
            || format!("{error}"),
            |blob| {
                // SAFETY: the blob owns this buffer for as long as `blob` is alive.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    )
                };
                String::from_utf8_lossy(bytes).to_string()
            },
        );
        message.into()
    })?;
    blob.ok_or_else(|| -> Box<dyn Error> { "D3DCompile returned no shader".into() })
}

fn nvenc_error(error: nvenc::sys::result::NVencError) -> Box<dyn Error> {
    format!("NVENC: {error:?}").into()
}

/// Returns a system-wide microsecond clock.
///
/// `Instant::now()` has an arbitrary process-local origin, so a WGC worker in
/// another process cannot share PTS or host timing values with its parent.
/// QPC is monotonic and has the same origin (boot) in every process on the
/// machine, which lets the parent and worker exchange capture/send stamps
/// directly and keeps audio and video on one session timeline.
pub fn host_monotonic_us() -> u64 {
    let frequency = qpc_frequency();
    let mut counter = 0i64;
    if unsafe { QueryPerformanceCounter(&mut counter) }.is_err() || counter < 0 {
        return 0;
    }
    let micros =
        u128::try_from(counter).unwrap_or(0) * 1_000_000 / u128::try_from(frequency).unwrap_or(1);
    u64::try_from(micros).unwrap_or(u64::MAX)
}

/// QPC ticks per second, falling back to 1 so callers never divide by zero.
fn qpc_frequency() -> i64 {
    static FREQUENCY: OnceLock<i64> = OnceLock::new();
    *FREQUENCY.get_or_init(|| {
        let mut value = 0i64;
        if unsafe { QueryPerformanceFrequency(&mut value) }.is_err() || value <= 0 {
            1
        } else {
            value
        }
    })
}

/// Converts a raw QPC value from WASAPI into [host_monotonic_us] units.
///
/// `IAudioCaptureClient::GetBuffer` reports the performance counter at which
/// the endpoint rendered the first frame of the packet, which is the moment
/// the audio was actually audible rather than when the capture thread woke.
pub fn qpc_us(qpc: u64) -> u64 {
    let micros = u128::from(qpc) * 1_000_000 / u128::try_from(qpc_frequency()).unwrap_or(1);
    u64::try_from(micros).unwrap_or(u64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn quality_preset_lookahead_is_disabled_for_single_surface_encoding() {
        // SAFETY: integer fields and C enums with zero variants permit zero initialization.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        rc.look_ahead_depth = 16;
        let fields = std::ptr::from_mut(&mut rc).cast::<u32>();
        // SAFETY: RC_FLAGS_INDEX is the packed u32 flags slot in NV_ENC_RC_PARAMS.
        unsafe {
            fields
                .add(RC_FLAGS_INDEX)
                .write(RC_ENABLE_LOOKAHEAD | (1 << 3));
        };
        configure_rate_control(&mut rc, 20_000_000, 60, true);
        assert_eq!(rc.look_ahead_depth, 0);
        // SAFETY: reading the same valid flags slot after configuration.
        let flags = unsafe { fields.add(RC_FLAGS_INDEX).read() };
        assert_eq!(flags & RC_ENABLE_LOOKAHEAD, 0);
        assert_ne!(flags & RC_ZERO_REORDER_DELAY, 0);
        assert_ne!(
            flags & (1 << 3),
            0,
            "preserve spatial adaptive quantization"
        );
    }

    #[test]
    fn vbv_holds_three_frame_budgets() {
        assert_eq!(vbv_buffer_bits(8_000_000, 30), 799_998);
        assert_eq!(vbv_buffer_bits(80_000_000, 120), 1_999_998);
        assert_eq!(vbv_buffer_bits(1_000_000, 0), 3_000_000);
    }

    #[test]
    fn rate_control_writes_cbr_and_vbv_slots() {
        // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
        // or a C enum with a zero variant, so all-zero bytes are a valid value.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        configure_rate_control(&mut rc, 6_800_000, 30, false);
        let fields = std::ptr::from_ref(&rc).cast::<u32>();
        // SAFETY: the struct is at least nine u32 slots long (see the const asserts).
        let slots: Vec<u32> = (0..9)
            .map(|index| unsafe { fields.add(index).read() })
            .collect();
        assert_eq!(slots[1], NVencParamsRcMode::CBR as u32);
        assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 6_800_000);
        assert_eq!(slots[6], 0, "maxBitRate stays unset for CBR");
        assert_eq!(slots[RC_VBV_BUFFER_SIZE_INDEX], 679_998);
        assert_eq!(slots[RC_VBV_INITIAL_DELAY_INDEX], 679_998);
    }

    #[test]
    fn quality_rate_control_uses_vbr_headroom() {
        // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
        // or a C enum with a zero variant, so all-zero bytes are a valid value.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        configure_rate_control(&mut rc, 8_000_000, 60, true);
        let fields = std::ptr::from_ref(&rc).cast::<u32>();
        // SAFETY: the struct spans at least nine u32 slots (see the const asserts).
        let slots: Vec<u32> = (0..9)
            .map(|index| unsafe { fields.add(index).read() })
            .collect();
        assert_eq!(slots[1], NVencParamsRcMode::VBR as u32);
        assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 8_000_000);
        assert_eq!(slots[RC_MAX_BIT_RATE_INDEX], 12_000_000);
        assert_eq!(
            slots[RC_VBV_BUFFER_SIZE_INDEX],
            vbv_buffer_bits(8_000_000, 60) * 3
        );
    }

    #[test]
    fn wgc_worker_frame_record_roundtrips() {
        let mut bytes = Vec::new();
        write_frame_record(&mut bytes, &[1, 2, 3, 4], true, 42, 100, 250).unwrap();
        assert_eq!(bytes.len(), WGC_RECORD_HEADER + 4);
        let mut cursor = Cursor::new(bytes);
        let mut buffer = Vec::new();
        let record = read_frame_record(&mut cursor, &mut buffer)
            .unwrap()
            .expect("frame record");
        assert!(record.keyframe);
        assert_eq!(record.pts_us, 42);
        assert_eq!(record.capture_host_us, 100);
        assert_eq!(record.send_host_us, 250);
        assert_eq!(record.data, [1, 2, 3, 4]);
        assert!(
            read_frame_record(&mut cursor, &mut buffer)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn wgc_worker_rejects_bad_magic_and_truncated_records() {
        let mut bytes = Vec::new();
        write_frame_record(&mut bytes, &[9], false, 1, 2, 3).unwrap();
        bytes[0] = b'X';
        let error = read_frame_record(&mut Cursor::new(bytes), &mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let mut bytes = Vec::new();
        write_frame_record(&mut bytes, &[9], false, 1, 2, 3).unwrap();
        bytes.truncate(WGC_RECORD_HEADER);
        let error = read_frame_record(&mut Cursor::new(bytes), &mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn host_clock_is_monotonic_and_microsecond_scale() {
        let first = host_monotonic_us();
        thread::sleep(Duration::from_millis(2));
        let second = host_monotonic_us();
        assert!(second > first);
        assert!(second - first >= 1_000);
    }

    #[test]
    fn wgc_pacer_keeps_steady_60fps_without_double_drops() {
        let t0 = Instant::now();
        let interval = Duration::from_micros(16_667);
        let mut next_emit = None;
        let mut emitted_at = Vec::new();

        // Simulate 144 Hz / 300 Hz vblank callbacks over 1 second (every 3.333 ms).
        for step in 0..300u64 {
            let now = t0 + Duration::from_micros(step * 3_333);
            if should_emit_frame(now, next_emit, interval) {
                emitted_at.push(now);
                advance_emit_deadline(now, &mut next_emit, interval);
            }
        }
        assert!(
            (59..=61).contains(&emitted_at.len()),
            "expected ~60 fps over 1s, got {}",
            emitted_at.len()
        );
        for pair in emitted_at.windows(2) {
            let gap = pair[1].duration_since(pair[0]);
            assert!(
                gap <= Duration::from_millis(21),
                "frame gap {gap:?} exceeded 60fps envelope"
            );
        }

        // Static-screen idle gap of 500 ms re-anchors cleanly without burst catch-up.
        let resume = t0 + Duration::from_millis(1_500);
        assert!(should_emit_frame(resume, next_emit, interval));
        advance_emit_deadline(resume, &mut next_emit, interval);
        let too_soon = resume + Duration::from_millis(8);
        assert!(!should_emit_frame(too_soon, next_emit, interval));
    }
}
