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

use std::io::{self, BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::CaptureError;
use nvenc::bitstream::BitStream;
use nvenc::encoder::{Encoder, RegisteredResource};
use nvenc::session::{InitParams, Session};
use nvenc::sys::enums::{
    NVencBufferFormat, NVencParamsRcMode, NVencPicStruct, NVencPicType, NVencTuningInfo,
};
use nvenc::sys::guids::{
    NV_ENC_CODEC_AV1_GUID, NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_PRESET_P3_GUID,
    NV_ENC_PRESET_P6_GUID,
};
use nvenc::sys::structs::{Guid, NVencRcParams};
use orchardpane_transport::codec::{Codec, CodecSet, WIRE_AV1, WIRE_HEVC};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX, D3D11_COMPARISON_NEVER,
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
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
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

/// WGC runs in a short-lived child process. WinRT's capture teardown can fault
/// when a second session starts in the same process, so each WGC session owns a
/// fresh process and exits it after the client disconnects. The parent side of
/// the pipe is deliberately simple: fixed-size little-endian records carrying
/// one encoded access unit plus its host timestamps.
const WGC_FRAME_MAGIC: [u8; 4] = *b"OWF1";
const WGC_RECORD_FRAME: u8 = 1;
const MAX_WGC_FRAME_BYTES: usize = 64 * 1024 * 1024;
/// magic + record kind + keyframe byte + two reserved bytes + three u64
/// timestamps + two u32 stage durations + u32 payload length.
const WGC_RECORD_HEADER: usize = 4 + 1 + 1 + 2 + 8 + 8 + 8 + 4 + 4 + 4;

#[derive(Debug)]
struct WgcFrameRecord<'a> {
    keyframe: bool,
    pts_us: u64,
    capture_host_us: u64,
    send_host_us: u64,
    stages: FrameStages,
    data: &'a [u8],
}

fn write_frame_record(
    writer: &mut impl Write,
    data: &[u8],
    keyframe: bool,
    pts_us: u64,
    capture_host_us: u64,
    send_host_us: u64,
    stages: FrameStages,
) -> io::Result<()> {
    let data_len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    let mut header = [0u8; WGC_RECORD_HEADER];
    header[0..4].copy_from_slice(&WGC_FRAME_MAGIC);
    header[4] = WGC_RECORD_FRAME;
    header[5] = u8::from(keyframe);
    header[8..16].copy_from_slice(&pts_us.to_be_bytes());
    header[16..24].copy_from_slice(&capture_host_us.to_be_bytes());
    header[24..32].copy_from_slice(&send_host_us.to_be_bytes());
    header[32..36].copy_from_slice(&stages.capture_us.to_be_bytes());
    header[36..40].copy_from_slice(&stages.encode_us.to_be_bytes());
    header[40..44].copy_from_slice(&data_len.to_be_bytes());
    writer.write_all(&header)?;
    writer.write_all(data)?;
    writer.flush()
}

/// Reads exactly `buffer.len()` bytes, returning `false` on a clean EOF before
/// any byte was read. A partial record is an error.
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
        header[40..44]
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
    let word = |range: std::ops::Range<usize>| -> u32 {
        let mut bytes = [0u8; 4];
        bytes.copy_from_slice(&header[range]);
        u32::from_be_bytes(bytes)
    };
    Ok(Some(WgcFrameRecord {
        keyframe: header[5] != 0,
        pts_us: value(8..16),
        capture_host_us: value(16..24),
        send_host_us: value(24..32),
        stages: FrameStages {
            capture_us: word(32..36),
            encode_us: word(36..40),
        },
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

fn start_wgc_worker(
    monitor: Monitor,
    flags: Arc<CaptureFlags>,
) -> Result<WindowsCaptureControl, CaptureError> {
    let monitor_index = monitor
        .index()
        .map_err(|error| format!("read monitor index for WGC worker: {error}"))?;
    let epoch_us = session_epoch(&flags, host_monotonic_us());
    // The worker channel is a loopback TCP stream, not stdout. The NVENC
    // wrapper prints lifecycle messages to stdout on drop, which would corrupt
    // a shared stdout frame pipe; sending those to NUL keeps the channel clean
    // and prevents a panic when the parent closes it.
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|error| format!("bind WGC worker channel: {error}"))?;
    let worker_port = listener
        .local_addr()
        .map_err(|error| format!("read WGC worker channel port: {error}"))?
        .port();
    let executable = std::env::current_exe()
        .map_err(|error| format!("locate the host executable for WGC worker: {error}"))?;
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
        .arg("--worker-port")
        .arg(worker_port.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|error| format!("spawn WGC worker: {error}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "WGC worker stdin was not piped".to_string())?;

    listener
        .set_nonblocking(true)
        .map_err(|error| format!("configure WGC worker channel: {error}"))?;
    let accept_deadline = Instant::now() + Duration::from_secs(5);
    let worker_stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= accept_deadline {
                    if let Err(error) = child.kill() {
                        tracing::debug!(?error, "child.kill failed");
                    }
                    if let Err(error) = child.wait() {
                        tracing::debug!(?error, "child.wait failed");
                    }
                    return Err(CaptureError::Wgc(
                        "WGC worker did not connect to its channel".to_string(),
                    ));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                if let Err(error) = child.kill() {
                    tracing::debug!(?error, "child.kill failed");
                }
                if let Err(error) = child.wait() {
                    tracing::debug!(?error, "child.wait failed");
                }
                return Err(CaptureError::Wgc(format!(
                    "accept WGC worker channel: {error}"
                )));
            }
        }
    };
    if let Err(error) = worker_stream.set_nodelay(true) {
        tracing::debug!(?error, "worker_stream.set_nodelay failed");
    }
    // On Windows the accepted socket inherits the listener's non-blocking
    // mode. The reader wants a normal blocking stream.
    if let Err(error) = worker_stream.set_nonblocking(false) {
        if let Err(error) = child.kill() {
            tracing::debug!(?error, "child.kill failed");
        }
        if let Err(error) = child.wait() {
            tracing::debug!(?error, "child.wait failed");
        }
        return Err(CaptureError::Wgc(format!(
            "configure WGC worker socket: {error}"
        )));
    }

    let sink = Arc::clone(&flags.sink);
    let reader_flags = Arc::clone(&flags);
    let reader = thread::Builder::new()
        .name("opv2-wgc-worker-reader".to_string())
        .spawn(move || {
            let mut worker_stream = io::BufReader::new(worker_stream);
            let mut buffer = Vec::new();
            loop {
                match read_frame_record(&mut worker_stream, &mut buffer) {
                    Ok(Some(record)) => sink.deliver_timed(
                        record.data,
                        record.keyframe,
                        record.pts_us,
                        record.capture_host_us,
                        record.send_host_us,
                        record.stages,
                    ),
                    Ok(None) => break,
                    Err(error) => {
                        if !reader_flags.stop.load(Ordering::Relaxed) {
                            tracing::error!(%error, "WGC worker pipe failed");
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
            return Err(CaptureError::Thread(format!(
                "spawn WGC worker reader: {error}"
            )));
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
                if (width, height, bitrate) != (last_width, last_height, last_bitrate)
                    && let Ok(mut stdin) = controller_stdin.lock()
                {
                    if let Err(error) = writeln!(stdin, "R {width} {height} {bitrate}") {
                        tracing::warn!(?error, "writeln! failed");
                    }
                    if let Err(error) = stdin.flush() {
                        tracing::warn!(?error, "stdin.flush failed");
                    }
                    last_width = width;
                    last_height = height;
                    last_bitrate = bitrate;
                }
                thread::sleep(Duration::from_millis(50));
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
            return Err(CaptureError::Thread(format!(
                "spawn WGC worker controller: {error}"
            )));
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
#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub fn run_wgc_worker(
    monitor_index: usize,
    fps: u32,
    codec: u8,
    bitrate_bps: u32,
    width: u32,
    height: u32,
    epoch_us: u64,
    worker_port: u16,
    encode_quality: bool,
) -> Result<(), CaptureError> {
    if worker_port == 0 {
        return Err(CaptureError::Wgc(
            "WGC worker requires --worker-port".to_string(),
        ));
    }
    let monitor = windows_capture::monitor::Monitor::from_index(monitor_index)
        .map_err(|error| format!("monitor {monitor_index}: {error:?}"))?;
    let stream = TcpStream::connect(("127.0.0.1", worker_port))
        .map_err(|error| format!("connect to WGC parent on port {worker_port}: {error}"))?;
    if let Err(error) = stream.set_nodelay(true) {
        tracing::debug!(?error, "stream.set_nodelay failed");
    }
    let flags = Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe: Arc::new(AtomicBool::new(false)),
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::new(AtomicU64::new(epoch_us)),
        sink: Arc::new(WgcWorkerSink {
            stream: Mutex::new(io::BufWriter::new(stream)),
        }),
        fps: fps.max(1),
        bitrate_bps: bitrate_bps.max(1),
        desired_width: AtomicU32::new(width),
        desired_height: AtomicU32::new(height),
        desired_bitrate_bps: AtomicU32::new(bitrate_bps.max(1)),
        desired_fps: AtomicU32::new(fps.max(1)),
        codec,
        encode_quality,
    });
    let control = start_wgc(monitor, Arc::clone(&flags))?;
    for line in io::stdin().lock().lines() {
        let line = line.map_err(|error| format!("read WGC worker command: {error}"))?;
        match line.trim() {
            "Q" | "q" => break,
            "K" | "k" => flags.force_keyframe.store(true, Ordering::Relaxed),
            other if other.starts_with('R') => {
                // WGC's encoder is rebuilt only between sessions in this
                // compatibility path. Keep the live session's geometry; a new
                // client session starts a fresh worker with the new values.
                tracing::info!(command = other, "WGC worker keeps its initial encoder");
            }
            "" => {}
            other => tracing::warn!(command = other, "unknown WGC worker command"),
        }
    }
    control.stop();
    Ok(())
}

struct WgcWorkerSink {
    stream: Mutex<io::BufWriter<TcpStream>>,
}

impl FrameSink for WgcWorkerSink {
    fn deliver(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
    ) {
        self.deliver_timed(
            data,
            keyframe,
            pts_us,
            capture_host_us,
            send_host_us,
            FrameStages::default(),
        );
    }

    fn deliver_timed(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
        stages: FrameStages,
    ) {
        let Ok(mut stream) = self.stream.lock() else {
            return;
        };
        if let Err(error) = write_frame_record(
            &mut *stream,
            data,
            keyframe,
            pts_us,
            capture_host_us,
            send_host_us,
            stages,
        ) {
            tracing::error!(%error, "write WGC worker frame");
        }
    }
}

fn start_wgc(
    monitor: Monitor,
    flags: Arc<CaptureFlags>,
) -> Result<WgcCaptureControl, CaptureError> {
    let thread_flags = Arc::clone(&flags);
    let join = thread::Builder::new()
        .name("opv2-win-capture-wgc".to_string())
        .spawn(move || {
            while !thread_flags.stop.load(Ordering::Relaxed) {
                thread_flags.wgc_closed.store(false, Ordering::Relaxed);
                let interval =
                    Duration::from_micros(1_000_000 / u64::from(thread_flags.fps.max(1)));
                let settings = Settings::new(
                    monitor,
                    CursorCaptureSettings::WithoutCursor,
                    DrawBorderSettings::WithoutBorder,
                    SecondaryWindowSettings::Default,
                    MinimumUpdateIntervalSettings::Custom(interval),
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

// WgcState holds the NVENC encoder, registered D3D11 resource, and textures.
// Because Win32/NVENC raw pointers and D3D resources have thread affinity or
// lack Send in nvenc, WgcState is strictly !Send. It is constructed, used, and
// dropped exclusively on the dedicated capture callback thread via WGC_STATE.
thread_local! {
    static WGC_STATE: std::cell::RefCell<Option<WgcState>> = const { std::cell::RefCell::new(None) };
}

struct WgcCapture {
    flags: Arc<CaptureFlags>,
    last_emit: Option<Instant>,
}

struct WgcState {
    encoder: Encoder,
    registered: RegisteredResource,
    bitstream: BitStream,
    texture: ID3D11Texture2D,
    frame_count: u64,
    gop: u64,
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        WGC_STATE.with_borrow_mut(|state| *state = None);
    }
}

impl GraphicsCaptureApiHandler for WgcCapture {
    type Flags = Arc<CaptureFlags>;
    type Error = CaptureError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        WGC_STATE.with_borrow_mut(|state| *state = None);
        Ok(Self {
            flags: ctx.flags,
            last_emit: None,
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
        let interval = Duration::from_micros(1_000_000 / u64::from(self.flags.fps.max(1)));
        if self.last_emit.is_some_and(|last| last.elapsed() < interval) {
            return Ok(());
        }
        let capture_host_us = host_monotonic_us();
        WGC_STATE.with_borrow_mut(|state_opt| -> Result<(), CaptureError> {
            if state_opt.is_none() {
                *state_opt = Some(initialize_wgc(frame, &self.flags)?);
            }
            let Some(state) = state_opt.as_mut() else {
                return Ok(());
            };
            let capture_start = Instant::now();
            // SAFETY: the frame's device context and source texture are live for
            // the callback, and `state.texture` was created from the same device
            // with the frame's description.
            unsafe {
                frame
                    .device_context()
                    .CopyResource(&state.texture, frame.as_raw_texture());
            }
            let capture_us = micros_u32(capture_start.elapsed());
            let forced = self.flags.force_keyframe.swap(false, Ordering::Relaxed);
            let keyframe = forced || state.frame_count.is_multiple_of(state.gop);
            let pts_us =
                capture_host_us.saturating_sub(session_epoch(&self.flags, capture_host_us));
            let pic_type = if keyframe {
                NVencPicType::IDR
            } else {
                NVencPicType::P
            };
            let encode_start = Instant::now();
            let has_packet = handle_nvenc_picture_result(state.encoder.encode_picture(
                &state.registered,
                &state.bitstream,
                usize::try_from(state.frame_count).unwrap_or(usize::MAX),
                pts_us,
                NVencBufferFormat::ABGR,
                NVencPicStruct::Frame,
                pic_type,
                None,
            ))?;
            let encode_us = micros_u32(encode_start.elapsed());
            if has_packet {
                let lock = state.bitstream.try_lock(true).map_err(wgc_nvenc_error)?;
                let data = lock.as_slice().to_vec();
                drop(lock);
                let send_host_us = host_monotonic_us();
                self.flags.sink.deliver_timed(
                    &data,
                    keyframe,
                    pts_us,
                    capture_host_us,
                    send_host_us,
                    FrameStages {
                        capture_us,
                        encode_us,
                    },
                );
            } else if forced {
                self.flags.force_keyframe.store(true, Ordering::Relaxed);
            }
            state.frame_count = state.frame_count.saturating_add(1);
            Ok(())
        })?;
        self.last_emit = Some(Instant::now());
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.flags.wgc_closed.store(true, Ordering::Relaxed);
        WGC_STATE.with_borrow_mut(|state| *state = None);
        Ok(())
    }
}

fn initialize_wgc(frame: &Frame<'_>, flags: &CaptureFlags) -> Result<WgcState, CaptureError> {
    let width = frame.width();
    let height = frame.height();
    let codec_guid = nvenc_codec_guid(flags.codec);
    let session: Session<nvenc::session::NeedsConfig> =
        Session::open_dx(frame.device()).map_err(wgc_nvenc_error)?;
    let (preset_guid, tuning) = encoder_profile(flags.encode_quality);
    let (session, mut config) = session
        .get_encode_preset_config_ex(codec_guid.clone(), preset_guid, tuning)
        .map_err(wgc_nvenc_error)?;
    let fps = flags.fps.max(1);
    config.preset_cfg.gop_len = fps.saturating_mul(2);
    config.preset_cfg.frame_interval_p = 1;
    configure_rate_control(
        &mut config.preset_cfg.rc_params,
        flags.bitrate_bps,
        fps,
        flags.encode_quality,
    );
    let (preset_guid, tuning) = encoder_profile(flags.encode_quality);
    let init = InitParams {
        encode_guid: codec_guid,
        preset_guid,
        resolution: [width, height],
        aspect_ratio: [width, height],
        frame_rate: [fps, 1],
        tuning_info: tuning,
        buffer_format: NVencBufferFormat::ABGR,
        encode_config: &mut config.preset_cfg,
        enable_ptd: true,
        max_encoder_resolution: [width, height],
    };
    let encoder = session.init_encoder(init).map_err(wgc_nvenc_error)?;
    let desc = *frame.desc();
    let mut texture = None;
    // SAFETY: `desc` describes the captured frame, `texture` is a valid
    // out-pointer, and the frame's device stays alive for the callback.
    unsafe {
        frame
            .device()
            .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
            .map_err(|error| -> CaptureError { format!("create WGC texture: {error}").into() })?;
        let texture = texture.ok_or_else(|| -> CaptureError {
            "D3D11 did not create the WGC texture".to_string().into()
        })?;
        frame
            .device_context()
            .CopyResource(&texture, frame.as_raw_texture());
        let registered = encoder
            .register_resource_dx11(&texture, NVencBufferFormat::ABGR, 0)
            .map_err(wgc_nvenc_error)?;
        let bitstream = encoder.create_bitstream_buffer().map_err(wgc_nvenc_error)?;
        Ok(WgcState {
            encoder,
            registered,
            bitstream,
            texture,
            frame_count: 0,
            gop: u64::from(fps.saturating_mul(2)),
        })
    }
}

/// Frame budgets the NVENC VBV may hold. Without an explicit VBV, NVENC's
/// default buffer let the first frames after an encoder (re)start reach
/// 180-300 KB at 720p and 5-7 Mbps, about ten frame budgets. That burst
/// overflowed the iOS client's receive queues; the reported loss made ABR
/// restart NVENC again, which sent another burst. Two frame budgets keep an
/// IDR to about 70 paced datagrams while still giving it more than a P frame.
const VBV_FRAMES: u32 = 2;

/// VBV size in bits for a CBR stream.
fn vbv_buffer_bits(bitrate_bps: u32, fps: u32) -> u32 {
    (bitrate_bps / fps.max(1)).saturating_mul(VBV_FRAMES).max(1)
}

// nvenc 0.1.0 keeps `vbv_buffer_size` and `vbv_initial_delay` private. They
// are written by position in the `#[repr(C)]` NV_ENC_RC_PARAMS layout:
// version, rateControlMode (C enum), constQP (3 x u32), averageBitRate,
// maxBitRate, vbvBufferSize, vbvInitialDelay, bit_fields. These checks pin that
// layout at compile time against the public fields on either side.
const RC_AVERAGE_BIT_RATE_INDEX: usize = 5;
const RC_MAX_BIT_RATE_INDEX: usize = 6;
const RC_VBV_BUFFER_SIZE_INDEX: usize = 7;
const RC_VBV_INITIAL_DELAY_INDEX: usize = 8;
const RC_BIT_FIELDS_INDEX: usize = 9;
const RC_ENABLE_LOOKAHEAD_BIT: u32 = 1 << 5;
const RC_ZERO_REORDER_DELAY_BIT: u32 = 1 << 9;

const _: () =
    assert!(std::mem::offset_of!(NVencRcParams, average_bit_rate) == RC_AVERAGE_BIT_RATE_INDEX * 4);
const _: () = assert!(std::mem::offset_of!(NVencRcParams, look_ahead_depth) == 90);
const _: () = assert!(RC_BIT_FIELDS_INDEX * 4 == 36);
const _: () =
    assert!(RC_BIT_FIELDS_INDEX * 4 < std::mem::offset_of!(NVencRcParams, look_ahead_depth));

/// Preset and tuning for the two encoder profiles.
fn encoder_profile(quality: bool) -> (Guid, NVencTuningInfo) {
    if quality {
        (NV_ENC_PRESET_P6_GUID, NVencTuningInfo::HighQuality)
    } else {
        (NV_ENC_PRESET_P3_GUID, NVencTuningInfo::LowLatency)
    }
}

/// Latency mode is CBR with a two-frame VBV. Quality mode uses VBR: the
/// average stays at the negotiated bitrate, but a complex frame may spend
/// 1.5x it and the VBV holds six frame budgets, so text and I-frames are not
/// quantised flat by a two-frame hard cap.
///
/// Both profiles clear look-ahead (`look_ahead_depth = 0`, bit 5 cleared) and
/// set `zeroReorderDelay` (bit 9). Remote desktop streaming requires
/// single-frame encode latency; NVENC's HighQuality/P6 preset enables look-ahead
/// by default, which causes NVENC to buffer frames and return
/// `NV_ENC_ERR_NEED_MORE_INPUT`.
fn configure_rate_control(rc: &mut NVencRcParams, bitrate_bps: u32, fps: u32, quality: bool) {
    rc.average_bit_rate = bitrate_bps;
    rc.look_ahead_depth = 0;
    let fields = std::ptr::from_mut(rc).cast::<u32>();
    // SAFETY: `rc` is a live, exclusive NV_ENC_RC_PARAMS. The const asserts
    // above pin the u32 slots, and every index lies inside the struct.
    unsafe {
        let bitfields = fields.add(RC_BIT_FIELDS_INDEX);
        let flags = (bitfields.read() & !RC_ENABLE_LOOKAHEAD_BIT) | RC_ZERO_REORDER_DELAY_BIT;
        bitfields.write(flags);

        if quality {
            rc.rate_control_mode = NVencParamsRcMode::VBR;
            let vbv = vbv_buffer_bits(bitrate_bps, fps).saturating_mul(3);
            fields
                .add(RC_MAX_BIT_RATE_INDEX)
                .write((bitrate_bps / 2).saturating_mul(3).max(bitrate_bps));
            fields.add(RC_VBV_BUFFER_SIZE_INDEX).write(vbv);
            fields.add(RC_VBV_INITIAL_DELAY_INDEX).write(vbv);
            return;
        }

        rc.rate_control_mode = NVencParamsRcMode::CBR;
        let vbv = vbv_buffer_bits(bitrate_bps, fps);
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
    let supported = match query_nvenc_codecs() {
        Ok(guids) => guids,
        Err(error) => {
            tracing::warn!(%error, "NVENC capability probe failed; offering H.264 only");
            return CodecSet::EMPTY.with(Codec::H264);
        }
    };
    let mut set = CodecSet::EMPTY.with(Codec::H264);
    for (codec, guid) in [
        (Codec::Hevc, NV_ENC_CODEC_HEVC_GUID),
        (Codec::Av1, NV_ENC_CODEC_AV1_GUID),
    ] {
        if supported.contains(&guid) {
            set = set.with(codec);
        }
    }
    tracing::info!(
        h264 = set.contains(Codec::H264),
        hevc = set.contains(Codec::Hevc),
        av1 = set.contains(Codec::Av1),
        "NVENC hardware encoders"
    );
    set
}

fn query_nvenc_codecs() -> Result<Vec<Guid>, CaptureError> {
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

fn wgc_nvenc_error(error: nvenc::sys::result::NVencError) -> CaptureError {
    format!("NVENC: {error:?}").into()
}

/// Translates the result of `encode_picture` into whether a packet is ready.
///
/// `NVencError::NeedMoreInput` indicates the encoder has buffered the input
/// frame but has not yet emitted a packet (e.g. look-ahead or reordering).
/// This is a non-fatal condition: no packet is available from the bitstream
/// buffer yet, but the session remains healthy and must not be torn down.
fn handle_nvenc_picture_result(
    result: Result<(), nvenc::sys::result::NVencError>,
) -> Result<bool, CaptureError> {
    match result {
        Ok(()) => Ok(true),
        Err(nvenc::sys::result::NVencError::NeedMoreInput) => Ok(false),
        Err(error) => Err(format!("NVENC: {error:?}").into()),
    }
}

struct Converter {
    source: ID3D11Texture2D,
    target: ID3D11Texture2D,
    encoder_texture: ID3D11Texture2D,
    sync_staging: ID3D11Texture2D,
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
    },
    Wmf {
        encoder: crate::wmf::WmfH264Encoder,
        staging_texture: ID3D11Texture2D,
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

    /// When the capture loop next needs to service this pipeline, in the
    /// `capture_host_us` timebase.
    fn next_deadline_us(&self, now_us: u64) -> u64 {
        if let Some(at) = self.retry_after
            && let Some(remaining) = at.checked_duration_since(Instant::now())
        {
            let remaining_us = u64::try_from(remaining.as_micros()).unwrap_or(u64::MAX);
            return now_us.saturating_add(remaining_us);
        }
        let desired_fps = self.flags.desired_fps.load(Ordering::Relaxed).clamp(1, 240);
        let frame_interval_us = 1_000_000 / u64::from(desired_fps);
        pipeline_deadline_us(
            self.state.is_some(),
            self.state.as_ref().and_then(|s| s.last_encoded_capture_us),
            self.state.as_ref().and_then(|s| s.last_copied_capture_us),
            frame_interval_us,
            now_us,
        )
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
    ) -> Result<(), CaptureError> {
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
                            // SAFETY: `source.device` is the live D3D11 device
                            // that owns the textures used by this pipeline.
                            if let Ok(context) = unsafe { source.device.GetImmediateContext() } {
                                render_converter(&next.converter, &context);
                                sync_encoder_texture(&next.converter, &context);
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
                // SAFETY: `source.device` is the live D3D11 device that
                // created `last` and the converter textures.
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
                    encode_and_send(state, flags, capture_host_us, 0)?;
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
        let mut capture_us = 0u32;
        if copy_due || encode_due {
            state.last_copied_capture_us = Some(capture_host_us);
            let capture_start = Instant::now();
            copy_texture_to_encoder(state, frame.device_context(), frame.texture());
            capture_us = micros_u32(capture_start.elapsed());
        }
        if !encode_due {
            return Ok(());
        }
        state.last_encoded_capture_us = Some(capture_host_us);

        // The caller keeps the duplication frame alive until every viewer has
        // consumed its copy; releasing it first can let the GPU copy race with
        // DXGI recycling the source and produce a black frame.
        encode_and_send(state, flags, capture_host_us, capture_us)?;
        // Duplication can wake only when the desktop changes (for example at
        // 60 Hz on a static test desktop). If the acquisition gap is longer than
        // 1.5 frame intervals, encode a duplicate with the next frame's PTS so
        // the stream still reaches the negotiated rate.
        if acquisition_gap_us > frame_interval_us * 3 / 2 {
            encode_and_send(
                state,
                flags,
                capture_host_us.saturating_add(frame_interval_us),
                0,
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
    // SAFETY: `create` is a valid texture description for this device and
    // `texture` is a valid out-pointer that lives until the call returns.
    let created =
        unsafe { device.CreateTexture2D(&raw const create, None, Some(&raw mut texture)) };
    if let Err(error) = created {
        tracing::warn!(%error, "last-frame texture unavailable; late joiners wait for a desktop change");
        return None;
    }
    texture
}

/// Next wake-up for one pipeline in the `capture_host_us` timebase. A
/// pipeline without encoder state (or without its first timestamps) must be
/// serviced on the next iteration, so the deadline is "now".
fn pipeline_deadline_us(
    has_state: bool,
    last_encoded_us: Option<u64>,
    last_copied_us: Option<u64>,
    frame_interval_us: u64,
    now_us: u64,
) -> u64 {
    if !has_state {
        return now_us;
    }
    match (last_encoded_us, last_copied_us) {
        (None, _) | (_, None) => now_us,
        (Some(encoded), Some(copied)) => {
            let encode_due = encoded.saturating_add(frame_interval_us);
            let copy_due = copied.saturating_add(frame_interval_us * 3 / 4);
            encode_due.min(copy_due)
        }
    }
}

/// How long `acquire_next_frame` may block before a pipeline deadline, in
/// milliseconds. Capped at 8 ms: on a static desktop the loop must still
/// wake fast enough to refresh the stream from the last encoded texture at
/// up to 120 fps, and a full 16 ms wait would cap that at roughly 60 fps.
/// `acquire_next_frame` itself returns as soon as the desktop changes, so
/// this only bounds the idle wait; it never makes the loop spin (the result
/// is never 0).
fn next_pipeline_wait_ms(deadlines: impl Iterator<Item = u64>, now_us: u64) -> u32 {
    const CAP_MS: u64 = 8;
    let wait_us = deadlines
        .min()
        .map_or(CAP_MS * 1_000, |due| due.saturating_sub(now_us));
    u32::try_from(wait_us.div_ceil(1_000).clamp(1, CAP_MS)).unwrap_or(CAP_MS as u32)
}

fn capture_loop(
    monitor: Monitor,
    hub: &CaptureHub,
    pipelines: &mut Vec<SessionPipeline>,
) -> Result<(), CaptureError> {
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|error| -> CaptureError { format!("DXGI duplication: {error:?}").into() })?;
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
        // Wake before the frame deadline so a static desktop can be refreshed
        // from the last encoded texture. A full 16 ms wait would cap a static
        // 120 fps stream at roughly 60 fps. The deadline-based wait replaces
        // the previous acquire(0) busy spin: acquire_next_frame still returns
        // as soon as the desktop changes, and on a static desktop it blocks
        // until the earliest pipeline deadline (capped at 8 ms).
        let now_us = host_monotonic_us();
        let timeout_ms =
            next_pipeline_wait_ms(pipelines.iter().map(|p| p.next_deadline_us(now_us)), now_us);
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
            if source_device.is_none() {
                source_device = Some(frame.device().clone());
                source_desc = Some(*frame.texture_desc());
                last_frame = create_last_frame_texture(frame.device(), frame.texture_desc());
            }
            if let Some(last) = last_frame.as_ref() {
                // SAFETY: `last` and `frame.texture()` are textures on the
                // same device, and the duplication frame is alive here.
                unsafe {
                    frame.device_context().CopyResource(last, frame.texture());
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

/// Keeps a staging texture mapped until the guard drops, so an early `?` from
/// the encoder cannot skip `Unmap` (RUST-12).
struct MappedTexture<'a> {
    context: &'a ID3D11DeviceContext,
    texture: &'a ID3D11Texture2D,
}

impl Drop for MappedTexture<'_> {
    fn drop(&mut self) {
        // SAFETY: the texture was mapped by the matching `Map` call and this
        // guard is the only owner of that mapping. Unmap is called once.
        unsafe {
            self.context.Unmap(self.texture, 0);
        }
    }
}

fn copy_texture_to_encoder(
    state: &mut EncoderState,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
) {
    // SAFETY: `texture` belongs to the same D3D11 device as the converter's
    // textures; `context` is that device's immediate context.
    unsafe {
        if state.converter.direct_copy {
            context.CopyResource(&state.converter.encoder_texture, texture);
        } else {
            context.CopyResource(&state.converter.source, texture);
            render_converter(&state.converter, context);
        }
        sync_encoder_texture(&state.converter, context);
    }
}

/// Scales the converter's source texture into its encoder texture.
fn render_converter(converter: &Converter, context: &ID3D11DeviceContext) {
    // SAFETY: every view, shader and sampler belongs to this converter's
    // device, and `context` is that device's immediate context.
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
        context.CopyResource(&converter.encoder_texture, &converter.target);
    }
}

/// Submits the GPU work and waits until the encoder texture is readable.
fn sync_encoder_texture(converter: &Converter, context: &ID3D11DeviceContext) {
    // SAFETY: the staging texture and encoder texture belong to this
    // converter's device; the 1x1 copy box is inside the encoder texture.
    unsafe {
        // Flush so the GPU copy is submitted before the duplication frame is
        // recycled; without this the encoder can read a black frame.
        context.Flush();
        // Flush only submits the copy. Wait for it to finish before NVENC reads
        // the registered texture, otherwise keyframes can be captured while the
        // copy is still in flight and the whole GOP is encoded black.
        let sync_box = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: 1,
            bottom: 1,
            back: 1,
        };
        context.CopySubresourceRegion(
            &converter.sync_staging,
            0,
            0,
            0,
            0,
            &converter.encoder_texture,
            0,
            Some(&sync_box),
        );
        let mut sync_mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(
                &converter.sync_staging,
                0,
                D3D11_MAP_READ,
                0,
                Some(&raw mut sync_mapped),
            )
            .is_ok()
        {
            context.Unmap(&converter.sync_staging, 0);
        }
    }
}

fn encode_and_send(
    state: &mut EncoderState,
    flags: &CaptureFlags,
    capture_host_us: u64,
    capture_us: u32,
) -> Result<(), CaptureError> {
    let forced = flags.force_keyframe.swap(false, Ordering::Relaxed);
    let keyframe = forced || state.frame_count.is_multiple_of(state.gop);
    let pts_us = capture_host_us.saturating_sub(session_epoch(flags, capture_host_us));
    let encode_start = Instant::now();
    let measured_encode_us;

    let frame_bytes = match &mut state.active {
        ActiveEncoder::Nvenc {
            encoder,
            registered,
            bitstream,
        } => {
            let pic_type = if keyframe {
                NVencPicType::IDR
            } else {
                NVencPicType::P
            };
            let has_packet = handle_nvenc_picture_result(encoder.encode_picture(
                registered,
                bitstream,
                usize::try_from(state.frame_count).unwrap_or(usize::MAX),
                pts_us,
                NVencBufferFormat::ABGR,
                NVencPicStruct::Frame,
                pic_type,
                None,
            ))?;
            measured_encode_us = micros_u32(encode_start.elapsed());
            if has_packet {
                let lock = bitstream.try_lock(true).map_err(nvenc_error)?;
                // Deliver straight from the locked bitstream: the old `.to_vec()`
                // copied every encoded frame before the sender copied it again
                // (PERF-6).
                let slice = lock.as_slice();
                let send_host_us = host_monotonic_us();
                flags.sink.deliver_timed(
                    slice,
                    keyframe,
                    pts_us,
                    capture_host_us,
                    send_host_us,
                    FrameStages {
                        capture_us,
                        encode_us: measured_encode_us,
                    },
                );
                slice.len()
            } else {
                if forced {
                    flags.force_keyframe.store(true, Ordering::Relaxed);
                }
                0
            }
        }
        ActiveEncoder::Wmf {
            encoder,
            staging_texture,
        } => {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            // SAFETY: `staging_texture` is a CPU-readable staging texture owned
            // by `state`; `mapped` is a valid out-pointer. The returned pointer
            // is read only until `MappedTexture` drops.
            unsafe {
                let context = state.converter.source.GetDevice()?.GetImmediateContext()?;
                let staging_texture: &ID3D11Texture2D = staging_texture;
                context.CopyResource(staging_texture, &state.converter.encoder_texture);
                context.Map(staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                let mapping = MappedTexture {
                    context: &context,
                    texture: staging_texture,
                };
                let row_pitch = mapped.RowPitch as usize;
                let height = state.height as usize;
                let width = state.width as usize;
                // SAFETY: `Map` returned a readable buffer of at least
                // `RowPitch * height` bytes, and `mapping` keeps it mapped.
                let bgra_slice =
                    std::slice::from_raw_parts(mapped.pData.cast::<u8>(), row_pitch * height);
                let (bytes, is_key) = if row_pitch == width * 4 {
                    encoder.encode(bgra_slice, pts_us, keyframe)?
                } else {
                    let mut contiguous = vec![0u8; width * height * 4];
                    for row in 0..height {
                        let src_start = row * row_pitch;
                        let dst_start = row * width * 4;
                        contiguous[dst_start..dst_start + width * 4]
                            .copy_from_slice(&bgra_slice[src_start..src_start + width * 4]);
                    }
                    encoder.encode(&contiguous, pts_us, keyframe)?
                };
                measured_encode_us = micros_u32(encode_start.elapsed());
                drop(mapping);
                let send_host_us = host_monotonic_us();
                flags.sink.deliver_timed(
                    &bytes,
                    is_key,
                    pts_us,
                    capture_host_us,
                    send_host_us,
                    FrameStages {
                        capture_us,
                        encode_us: measured_encode_us,
                    },
                );
                bytes.len()
            }
        }
    };

    let encode_us = u64::from(measured_encode_us);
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

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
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
) -> Result<EncoderState, CaptureError> {
    let width = width.max(2) & !1;
    let height = height.max(2) & !1;
    let codec_guid = nvenc_codec_guid(codec);

    let converter = create_converter(device, source_desc, width, height, reuse_source)?;
    let active = match Session::<nvenc::session::NeedsConfig>::open_dx(device) {
        Ok(session) => {
            let (preset_guid, tuning) = encoder_profile(encode_quality);
            let (session, mut config) = session
                .get_encode_preset_config_ex(codec_guid.clone(), preset_guid, tuning)
                .map_err(nvenc_error)?;
            let (preset_guid, tuning) = encoder_profile(encode_quality);
            let fps_val = fps.max(1);
            config.preset_cfg.gop_len = fps_val.saturating_mul(2);
            config.preset_cfg.frame_interval_p = 1;
            configure_rate_control(
                &mut config.preset_cfg.rc_params,
                bitrate_bps,
                fps_val,
                encode_quality,
            );
            let init = InitParams {
                encode_guid: codec_guid,
                preset_guid,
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
                .register_resource_dx11(&converter.encoder_texture, NVencBufferFormat::ABGR, 0)
                .map_err(nvenc_error)?;
            let bitstream = encoder.create_bitstream_buffer().map_err(nvenc_error)?;
            ActiveEncoder::Nvenc {
                encoder,
                registered,
                bitstream,
            }
        }
        Err(nv_err) => {
            tracing::info!(
                ?nv_err,
                "NVENC unavailable on this GPU; using Windows Media Foundation H.264 fallback"
            );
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
            // SAFETY: `staging_desc` is a CPU-readable staging description for
            // this device and `staging_texture` is a valid out-pointer.
            unsafe {
                device.CreateTexture2D(&staging_desc, None, Some(&mut staging_texture))?;
            }
            let staging_texture = staging_texture.ok_or("Failed to create WMF staging texture")?;
            let encoder = crate::wmf::WmfH264Encoder::new(width, height, fps, bitrate_bps)?;
            ActiveEncoder::Wmf {
                encoder,
                staging_texture,
            }
        }
    };

    Ok(EncoderState {
        active,
        converter,
        width,
        height,
        bitrate_bps,
        fps,
        frame_count: 0,
        gop: u64::from(fps.saturating_mul(2)),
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
) -> Result<Converter, CaptureError> {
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
    let mut target_texture = None;
    let mut target_render_view = None;
    let mut vertex_shader = None;
    let mut pixel_shader = None;
    let mut sampler = None;
    let mut rasterizer = None;
    // SAFETY: all textures, shaders and views are created on the live
    // `device`; each out-pointer is valid for its call and checked below.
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
                .map_err(|error| -> CaptureError {
                    format!("create FP16 source: {error}").into()
                })?;
            source_texture.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the conversion source"
                    .to_string()
                    .into()
            })?
        };
        device
            .CreateShaderResourceView(&source_texture, None, Some(&raw mut source_shader_view))
            .map_err(|error| -> CaptureError { format!("create source SRV: {error}").into() })?;
        let source_view = source_shader_view
            .take()
            .ok_or_else(|| -> CaptureError { "D3D11 did not create the source SRV".into() })?;

        let target_create = D3D11_TEXTURE2D_DESC {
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
                &raw const target_create,
                None,
                Some(&raw mut target_texture),
            )
            .map_err(|error| -> CaptureError { format!("create BGRA8 target: {error}").into() })?;
        let target_texture = target_texture.ok_or_else(|| -> CaptureError {
            "D3D11 did not create the conversion target"
                .to_string()
                .into()
        })?;
        let mut encoder_texture = None;
        let mut encoder_create = target_create;
        encoder_create.BindFlags = D3D11_BIND_SHADER_RESOURCE.0 as u32;
        device
            .CreateTexture2D(
                &raw const encoder_create,
                None,
                Some(&raw mut encoder_texture),
            )
            .map_err(|error| -> CaptureError {
                format!("create BGRA8 encoder input: {error}").into()
            })?;
        let encoder_texture = encoder_texture.ok_or_else(|| -> CaptureError {
            "D3D11 did not create the encoder input".to_string().into()
        })?;
        device
            .CreateRenderTargetView(&target_texture, None, Some(&raw mut target_render_view))
            .map_err(|error| -> CaptureError { format!("create target RTV: {error}").into() })?;
        let target_view = target_render_view
            .take()
            .ok_or_else(|| -> CaptureError { "D3D11 did not create the target RTV".into() })?;

        let vertex_blob = compile_shader(SHADER_SOURCE, "VSMain", "vs_5_0")?;
        let pixel_blob = compile_shader(SHADER_SOURCE, "PSMain", "ps_5_0")?;
        let vertex_bytes = std::slice::from_raw_parts(
            vertex_blob.GetBufferPointer().cast::<u8>(),
            vertex_blob.GetBufferSize(),
        );
        let pixel_bytes = std::slice::from_raw_parts(
            pixel_blob.GetBufferPointer().cast::<u8>(),
            pixel_blob.GetBufferSize(),
        );
        device
            .CreateVertexShader(vertex_bytes, None, Some(&raw mut vertex_shader))
            .map_err(|error| -> CaptureError { format!("create vertex shader: {error}").into() })?;
        device
            .CreatePixelShader(pixel_bytes, None, Some(&raw mut pixel_shader))
            .map_err(|error| -> CaptureError { format!("create pixel shader: {error}").into() })?;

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
            .map_err(|error| -> CaptureError { format!("create sampler: {error}").into() })?;

        let mut sync_staging = None;
        let sync_create = D3D11_TEXTURE2D_DESC {
            Width: 1,
            Height: 1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        device
            .CreateTexture2D(&raw const sync_create, None, Some(&raw mut sync_staging))
            .map_err(|error| -> CaptureError {
                format!("create copy sync staging: {error}").into()
            })?;
        let sync_staging = sync_staging.ok_or_else(|| -> CaptureError {
            "D3D11 did not create copy sync staging".to_string().into()
        })?;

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
            .map_err(|error| -> CaptureError { format!("create rasterizer: {error}").into() })?;

        Ok(Converter {
            source: source_texture,
            target: target_texture,
            encoder_texture,
            sync_staging,
            direct_copy: source_desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM
                && source_desc.Width == width
                && source_desc.Height == height,
            source_view,
            target_view,
            vertex: vertex_shader.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the vertex shader".into()
            })?,
            pixel: pixel_shader.ok_or_else(|| -> CaptureError {
                "D3D11 did not create the pixel shader".into()
            })?,
            sampler: sampler
                .ok_or_else(|| -> CaptureError { "D3D11 did not create the sampler".into() })?,
            rasterizer: rasterizer
                .ok_or_else(|| -> CaptureError { "D3D11 did not create the rasterizer".into() })?,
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

unsafe fn compile_shader(
    source: &str,
    entry: &str,
    target: &str,
) -> Result<ID3DBlob, CaptureError> {
    // SAFETY: `source`, `entry` and `target` are valid Rust strings for the
    // duration of the call; `D3DCompile` only reads them and writes the two
    // out-parameters, which are valid stack locals.
    unsafe {
        let entry = std::ffi::CString::new(entry)?;
        let target = std::ffi::CString::new(target)?;
        let mut blob: Option<ID3DBlob> = None;
        let mut errors: Option<ID3DBlob> = None;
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
        .map_err(|error| -> CaptureError {
            let message = errors.map_or_else(
                || format!("{error}"),
                |blob| {
                    let bytes = std::slice::from_raw_parts(
                        blob.GetBufferPointer().cast::<u8>(),
                        blob.GetBufferSize(),
                    );
                    String::from_utf8_lossy(bytes).to_string()
                },
            );
            message.into()
        })?;
        blob.ok_or_else(|| -> CaptureError { "D3DCompile returned no shader".into() })
    }
}

fn nvenc_error(error: nvenc::sys::result::NVencError) -> CaptureError {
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
    // SAFETY: `counter` is a valid out-pointer for QueryPerformanceCounter.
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
        // SAFETY: `value` is a valid out-pointer for QueryPerformanceFrequency.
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
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn vbv_holds_two_frame_budgets() {
        assert_eq!(vbv_buffer_bits(8_000_000, 30), 533_332);
        assert_eq!(vbv_buffer_bits(80_000_000, 120), 1_333_332);
        assert_eq!(vbv_buffer_bits(1_000_000, 0), 2_000_000);
    }

    #[test]
    fn rate_control_writes_cbr_and_vbv_slots() {
        // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
        // or a C enum with a zero variant, so all-zero bytes are a valid value.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        configure_rate_control(&mut rc, 6_800_000, 30, false);
        let fields = std::ptr::from_ref(&rc).cast::<u32>();
        // SAFETY: the struct is at least ten u32 slots long (see the const asserts).
        let slots: Vec<u32> = (0..=RC_BIT_FIELDS_INDEX)
            .map(|index| unsafe { fields.add(index).read() })
            .collect();
        assert_eq!(slots[1], NVencParamsRcMode::CBR as u32);
        assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 6_800_000);
        assert_eq!(slots[6], 0, "maxBitRate stays unset for CBR");
        assert_eq!(slots[RC_VBV_BUFFER_SIZE_INDEX], 453_332);
        assert_eq!(slots[RC_VBV_INITIAL_DELAY_INDEX], 453_332);
        assert_eq!(rc.look_ahead_depth, 0);
        assert_eq!(slots[RC_BIT_FIELDS_INDEX] & RC_ENABLE_LOOKAHEAD_BIT, 0);
        assert_ne!(slots[RC_BIT_FIELDS_INDEX] & RC_ZERO_REORDER_DELAY_BIT, 0);
    }

    #[test]
    fn quality_rate_control_uses_vbr_headroom() {
        // SAFETY: every NV_ENC_RC_PARAMS field is an integer, an integer array
        // or a C enum with a zero variant, so all-zero bytes are a valid value.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        configure_rate_control(&mut rc, 8_000_000, 60, true);
        let fields = std::ptr::from_ref(&rc).cast::<u32>();
        // SAFETY: the struct spans at least ten u32 slots (see the const asserts).
        let slots: Vec<u32> = (0..=RC_BIT_FIELDS_INDEX)
            .map(|index| unsafe { fields.add(index).read() })
            .collect();
        assert_eq!(slots[1], NVencParamsRcMode::VBR as u32);
        assert_eq!(slots[RC_AVERAGE_BIT_RATE_INDEX], 8_000_000);
        assert_eq!(slots[RC_MAX_BIT_RATE_INDEX], 12_000_000);
        assert_eq!(
            slots[RC_VBV_BUFFER_SIZE_INDEX],
            vbv_buffer_bits(8_000_000, 60) * 3
        );
        assert_eq!(rc.look_ahead_depth, 0);
        assert_eq!(slots[RC_BIT_FIELDS_INDEX] & RC_ENABLE_LOOKAHEAD_BIT, 0);
        assert_ne!(slots[RC_BIT_FIELDS_INDEX] & RC_ZERO_REORDER_DELAY_BIT, 0);
    }

    #[test]
    fn quality_rate_control_clears_lookahead_and_sets_zero_reorder_delay() {
        // SAFETY: every NV_ENC_RC_PARAMS field is an integer or C enum with a zero variant.
        let mut rc: NVencRcParams = unsafe { std::mem::MaybeUninit::zeroed().assume_init() };
        // Simulate NVIDIA preset P6 / HighQuality defaults
        rc.look_ahead_depth = 16;
        let fields = std::ptr::from_mut(&mut rc).cast::<u32>();
        // SAFETY: `rc` is a valid, uniquely borrowed NV_ENC_RC_PARAMS; RC_BIT_FIELDS_INDEX (slot 9)
        // is within the struct bounds.
        unsafe {
            fields
                .add(RC_BIT_FIELDS_INDEX)
                .write(RC_ENABLE_LOOKAHEAD_BIT);
        }

        configure_rate_control(&mut rc, 50_000_000, 60, true);

        assert_eq!(rc.look_ahead_depth, 0);
        // SAFETY: slot 9 is within `rc` bounds.
        let bitfields = unsafe { fields.add(RC_BIT_FIELDS_INDEX).read() };
        assert_eq!(
            bitfields & RC_ENABLE_LOOKAHEAD_BIT,
            0,
            "lookahead must be disabled"
        );
        assert_ne!(
            bitfields & RC_ZERO_REORDER_DELAY_BIT,
            0,
            "zeroReorderDelay must be set"
        );
    }

    #[test]
    fn need_more_input_is_handled_as_non_fatal_no_packet() {
        assert!(handle_nvenc_picture_result(Ok(())).unwrap());
        assert!(
            !handle_nvenc_picture_result(Err(nvenc::sys::result::NVencError::NeedMoreInput))
                .unwrap()
        );
        assert!(handle_nvenc_picture_result(Err(nvenc::sys::result::NVencError::Generic)).is_err());
    }

    #[test]
    fn wgc_worker_frame_record_roundtrips() {
        let mut bytes = Vec::new();
        write_frame_record(
            &mut bytes,
            &[1, 2, 3, 4],
            true,
            42,
            100,
            250,
            FrameStages {
                capture_us: 700,
                encode_us: 3_100,
            },
        )
        .unwrap();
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
        assert_eq!(record.stages.capture_us, 700);
        assert_eq!(record.stages.encode_us, 3_100);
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
        write_frame_record(&mut bytes, &[9], false, 1, 2, 3, FrameStages::default()).unwrap();
        bytes[0] = b'X';
        let error = read_frame_record(&mut Cursor::new(bytes), &mut Vec::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);

        let mut bytes = Vec::new();
        write_frame_record(&mut bytes, &[9], false, 1, 2, 3, FrameStages::default()).unwrap();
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

    struct NullSink;

    impl FrameSink for NullSink {
        fn deliver(&self, _data: &[u8], _keyframe: bool, _pts_us: u64, _c: u64, _s: u64) {}
    }

    fn test_flags(fps: u32) -> Arc<CaptureFlags> {
        Arc::new(CaptureFlags {
            stop: Arc::new(AtomicBool::new(false)),
            force_keyframe: Arc::new(AtomicBool::new(false)),
            wgc_closed: Arc::new(AtomicBool::new(false)),
            epoch_us: Arc::new(AtomicU64::new(0)),
            sink: Arc::new(NullSink),
            fps,
            bitrate_bps: 1_000_000,
            desired_width: AtomicU32::new(64),
            desired_height: AtomicU32::new(64),
            desired_bitrate_bps: AtomicU32::new(1_000_000),
            desired_fps: AtomicU32::new(fps),
            codec: 0,
            encode_quality: false,
        })
    }

    #[test]
    fn deadline_is_immediate_when_a_pipeline_is_due() {
        let now_us = 10_000_000;
        // Encoded 20 ms ago at 60 fps: the 16.6 ms deadline has passed.
        assert_eq!(
            pipeline_deadline_us(true, Some(now_us - 20_000), None, 16_666, now_us),
            now_us
        );
        // Encoded just now: next wake is the copy deadline, 3/4 of an
        // interval.
        assert_eq!(
            pipeline_deadline_us(true, Some(now_us), Some(now_us), 16_666, now_us),
            now_us + 12_499
        );
        // Copy deadline (3/4 interval) is earlier than the encode deadline
        // when the copy happened more recently than the encode.
        assert_eq!(
            pipeline_deadline_us(true, Some(now_us), Some(now_us - 10_000), 16_666, now_us),
            now_us + 2_499
        );
    }

    #[test]
    fn wait_is_immediate_when_a_pipeline_is_due() {
        let now_us = 10_000_000;
        // Due in the past -> wake on the next 1 ms tick.
        assert_eq!(
            next_pipeline_wait_ms([now_us - 20_000].into_iter(), now_us),
            1
        );
    }

    #[test]
    fn wait_is_capped_at_eight_ms_for_static_desktop() {
        let now_us = 10_000_000;
        // Due in 16.6 ms, capped to 8 ms so a static 120 fps stream is not
        // halved.
        assert_eq!(
            next_pipeline_wait_ms([now_us + 16_666].into_iter(), now_us),
            8
        );
    }

    #[test]
    fn wait_uses_the_earliest_pipeline_deadline() {
        let now_us = 10_000_000;
        assert_eq!(
            next_pipeline_wait_ms([now_us + 16_666, now_us + 3_000].into_iter(), now_us),
            3
        );
    }

    #[test]
    fn empty_pipeline_set_waits_the_full_cap() {
        let now_us = 10_000_000;
        assert_eq!(next_pipeline_wait_ms(std::iter::empty(), now_us), 8);
    }

    /// PERF-2: compares the old `acquire_next_frame(0)` busy poll with the
    /// deadline-based wait on an idle desktop. Prints CPU milliseconds per
    /// second for each. Run with:
    /// `cargo test -p orchardpane-windows-host dxgi_ -- --ignored --nocapture`
    #[test]
    #[ignore = "needs an interactive desktop; measures real DXGI idle CPU"]
    fn dxgi_deadline_wait_uses_less_idle_cpu_than_polling() {
        use windows::Win32::Foundation::FILETIME;
        use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

        fn process_cpu_100ns() -> u64 {
            let mut creation = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            // SAFETY: `GetCurrentProcess` is a valid pseudo-handle and all four
            // FILETIME out-pointers are valid for the call.
            unsafe {
                GetProcessTimes(
                    GetCurrentProcess(),
                    &raw mut creation,
                    &raw mut exit,
                    &raw mut kernel,
                    &raw mut user,
                )
            }
            .expect("GetProcessTimes");
            let ticks = |time: FILETIME| {
                (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
            };
            ticks(kernel).saturating_add(ticks(user))
        }

        fn measure(dup: &mut DxgiDuplicationApi, timeout_ms: u32, seconds: f64) -> f64 {
            let start = process_cpu_100ns();
            let deadline = Instant::now() + Duration::from_secs_f64(seconds);
            let mut frames = 0u64;
            while Instant::now() < deadline {
                match dup.acquire_next_frame(timeout_ms) {
                    Ok(_frame) => frames = frames.saturating_add(1),
                    Err(windows_capture::dxgi_duplication_api::Error::Timeout) => {}
                    Err(error) => panic!("acquire frame: {error:?}"),
                }
            }
            let elapsed = process_cpu_100ns().saturating_sub(start) as f64 / 10_000.0;
            println!(
                "timeout={timeout_ms}ms frames={frames} cpu_ms_per_s={:.1}",
                elapsed / seconds
            );
            elapsed / seconds
        }

        let monitor = Monitor::primary().expect("primary monitor");
        let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
            .expect("DXGI duplication");
        // Warm up the duplication and the process CPU counters.
        let _ = measure(&mut dup, 0, 0.5);
        let polling = measure(&mut dup, 0, 2.0);
        let deadline = measure(&mut dup, 8, 2.0);
        assert!(
            deadline < polling,
            "deadline wait should use less CPU than polling ({deadline} vs {polling} ms/s)"
        );
    }

    #[test]
    fn uninitialized_or_retrying_pipeline_wakes_immediately() {
        let now_us = 10_000_000;
        let uninitialized = SessionPipeline::new(test_flags(60), Arc::new(AtomicBool::new(false)));
        assert_eq!(uninitialized.next_deadline_us(now_us), now_us);

        let mut retrying = SessionPipeline::new(test_flags(60), Arc::new(AtomicBool::new(false)));
        retrying.retry_after = Some(Instant::now() + Duration::from_millis(500));
        let due = retrying.next_deadline_us(now_us);
        assert!(due > now_us);
    }

    #[test]
    fn wgc_capture_implements_send_without_unsafe_impl() {
        const fn assert_send<T: Send>() {}
        assert_send::<WgcCapture>();
    }

    /// EXTRA-13 / RUST-12: Exercises WGC capture start and stop from an owning supervisor thread.
    #[test]
    #[ignore = "needs an active display / GPU for WGC"]
    fn wgc_capture_lifecycle_from_owning_thread() {
        let Ok(monitor) = Monitor::primary() else {
            return;
        };
        let flags = test_flags(30);
        let control = match start_wgc(monitor, Arc::clone(&flags)) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(%e, "start_wgc not supported in this test environment");
                return;
            }
        };
        std::thread::sleep(Duration::from_millis(200));
        control.stop();
    }

    #[test]
    fn quality_mode_nvenc_session_produces_packets_immediately() {
        let mut device = None;
        // SAFETY: `device` is a valid out-pointer for D3D11CreateDevice.
        unsafe {
            if D3D11CreateDevice(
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
            .is_err()
            {
                return;
            }
        }
        let Some(device) = device else {
            return;
        };

        for &quality in &[false, true] {
            let session: Session<nvenc::session::NeedsConfig> = match Session::open_dx(&device) {
                Ok(s) => s,
                Err(_) => return,
            };
            let (preset_guid, tuning) = encoder_profile(quality);
            let codec_guid = nvenc_codec_guid(0);
            let Ok((session, mut config)) =
                session.get_encode_preset_config_ex(codec_guid.clone(), preset_guid, tuning)
            else {
                return;
            };

            config.preset_cfg.frame_interval_p = 1;
            config.preset_cfg.gop_len = 120;
            configure_rate_control(&mut config.preset_cfg.rc_params, 50_000_000, 60, quality);

            assert_eq!(config.preset_cfg.rc_params.look_ahead_depth, 0);
            assert_eq!(config.preset_cfg.frame_interval_p, 1);

            let (preset_guid, tuning) = encoder_profile(quality);
            let init = InitParams {
                encode_guid: codec_guid,
                preset_guid,
                resolution: [1920, 1080],
                aspect_ratio: [1920, 1080],
                frame_rate: [60, 1],
                tuning_info: tuning,
                buffer_format: NVencBufferFormat::ABGR,
                encode_config: &mut config.preset_cfg,
                enable_ptd: true,
                max_encoder_resolution: [1920, 1080],
            };
            let encoder = session.init_encoder(init).expect("init_encoder");

            let desc = D3D11_TEXTURE2D_DESC {
                Width: 1920,
                Height: 1080,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE)
                    .0
                    .cast_unsigned(),
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            let mut texture = None;
            // SAFETY: `desc` describes a valid 2D texture and `texture` is a valid out-pointer.
            unsafe {
                device
                    .CreateTexture2D(&desc, None, Some(&mut texture))
                    .expect("CreateTexture2D");
            }
            let texture = texture.expect("texture");
            let registered = encoder
                .register_resource_dx11(&texture, NVencBufferFormat::ABGR, 0)
                .expect("register_resource_dx11");
            let bitstream = encoder
                .create_bitstream_buffer()
                .expect("create_bitstream_buffer");

            let mut total_encode_duration = Duration::ZERO;
            let frame_count = 60;

            for frame_idx in 0..frame_count {
                let start = Instant::now();
                let res = encoder.encode_picture(
                    &registered,
                    &bitstream,
                    frame_idx,
                    frame_idx as u64 * 16666,
                    NVencBufferFormat::ABGR,
                    NVencPicStruct::Frame,
                    if frame_idx == 0 {
                        NVencPicType::IDR
                    } else {
                        NVencPicType::P
                    },
                    None,
                );
                let has_packet =
                    handle_nvenc_picture_result(res).expect("handle_nvenc_picture_result");
                assert!(
                    has_packet,
                    "mode quality={quality} must emit packet immediately on frame {frame_idx}"
                );
                let lock = bitstream.try_lock(true).expect("try_lock");
                assert!(
                    !lock.as_slice().is_empty(),
                    "encoded bitstream slice must not be empty"
                );
                total_encode_duration += start.elapsed();
            }

            let avg_encode_ms =
                total_encode_duration.as_secs_f64() * 1000.0 / f64::from(frame_count as u32);
            println!(
                "1080p60 mode quality={quality}: avg encode_ms={avg_encode_ms:.3} over {frame_count} frames"
            );
        }
    }
}
