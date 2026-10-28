use super::CaptureBackend;
use super::CaptureFlags;
use super::FrameSink;
use super::FrameStages;
use super::WindowsCaptureControl;
use super::clock::host_monotonic_us;
use super::micros_u32;
use super::nvenc_config::configure_rate_control;
use super::nvenc_config::encoder_profile;
use super::nvenc_config::handle_nvenc_picture_result;
use super::nvenc_config::nvenc_codec_guid;
use super::nvenc_config::wgc_nvenc_error;
use super::session_epoch;
use super::wgc_record::read_frame_record;
use super::wgc_record::write_frame_record;
use crate::error::CaptureError;
use nvenc::bitstream::BitStream;
use nvenc::encoder::Encoder;
use nvenc::encoder::RegisteredResource;
use nvenc::session::InitParams;
use nvenc::session::Session;
use nvenc::sys::enums::NVencBufferFormat;
use nvenc::sys::enums::NVencPicStruct;
use nvenc::sys::enums::NVencPicType;
use std::io;
use std::io::{BufRead, Write};
use std::net::TcpListener;
use std::net::TcpStream;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows_capture::capture::Context;
use windows_capture::capture::GraphicsCaptureApiHandler;
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::ColorFormat;
use windows_capture::settings::CursorCaptureSettings;
use windows_capture::settings::DirtyRegionSettings;
use windows_capture::settings::DrawBorderSettings;
use windows_capture::settings::MinimumUpdateIntervalSettings;
use windows_capture::settings::SecondaryWindowSettings;
use windows_capture::settings::Settings;
pub(super) fn start_wgc_worker(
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

pub(super) struct WgcCaptureControl {
    flags: Arc<CaptureFlags>,
    join: JoinHandle<()>,
}

impl WgcCaptureControl {
    pub(super) fn stop(self) {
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

pub(super) fn start_wgc(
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

pub(super) struct WgcCapture {
    pub(super) flags: Arc<CaptureFlags>,
    pub(super) last_emit: Option<Instant>,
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
