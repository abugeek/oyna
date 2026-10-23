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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nvenc::bitstream::BitStream;
use nvenc::encoder::{Encoder, RegisteredResource};
use nvenc::session::{InitParams, Session};
use nvenc::sys::enums::{
    NVencBufferFormat, NVencParamsRcMode, NVencPicStruct, NVencPicType, NVencTuningInfo,
};
use nvenc::sys::guids::{NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_PRESET_P3_GUID};
use windows::core::PCSTR;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11PixelShader, ID3D11RasterizerState, ID3D11RenderTargetView,
    ID3D11SamplerState, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_READ, D3D11_CULL_NONE, D3D11_FILL_SOLID, D3D11_FILTER_MIN_MAG_MIP_LINEAR,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_RASTERIZER_DESC, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
use windows_capture::dxgi_duplication_api::{DxgiDuplicationApi, DxgiDuplicationFormat};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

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
}

#[derive(Clone)]
pub struct CaptureFlags {
    pub stop: Arc<AtomicBool>,
    pub force_keyframe: Arc<AtomicBool>,
    pub wgc_closed: Arc<AtomicBool>,
    pub epoch_us: Arc<AtomicU64>,
    pub sink: Arc<dyn FrameSink>,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub codec: u8,
}

type WgcError = Box<dyn Error + Send + Sync>;
type WgcControl = CaptureControl<WgcCapture, WgcError>;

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

pub struct WindowsCaptureControl {
    flags: Arc<CaptureFlags>,
    join: Option<JoinHandle<()>>,
    wgc: Option<WgcControl>,
}

impl WindowsCaptureControl {
    pub fn stop(mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if let Some(control) = self.wgc.take() {
            let _ = control.stop();
        }
    }
}

impl Drop for WindowsCaptureControl {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if let Some(control) = self.wgc.take() {
            let _ = control.stop();
        }
    }
}

pub struct WindowsCapture;

impl WindowsCapture {
    pub fn start(
        monitor: Monitor,
        flags: Arc<CaptureFlags>,
    ) -> Result<WindowsCaptureControl, String> {
        // DXGI Desktop Duplication is the default at every rate. The optional
        // WGC backend is still available for compatibility testing, but WGC's
        // WinRT teardown can fault when a second session starts in the same
        // process, so it is no longer selected for 60 fps automatically.
        if std::env::var("ORCHARD_WGC_CAPTURE").is_ok_and(|value| value == "1") {
            return start_wgc(monitor, flags);
        }
        let thread_flags = Arc::clone(&flags);
        let join = thread::Builder::new()
            .name("opv2-win-capture".to_string())
            .spawn(move || {
                while !thread_flags.stop.load(Ordering::Relaxed) {
                    match capture_loop(monitor, &thread_flags) {
                        Ok(()) => break,
                        Err(error) => {
                            tracing::error!(
                                %error,
                                "capture lost; retrying (unlock the desktop / restore the display)"
                            );
                            thread_flags.force_keyframe.store(true, Ordering::Relaxed);
                            let mut waited_ms = 0;
                            while waited_ms < 1_000 && !thread_flags.stop.load(Ordering::Relaxed) {
                                thread::sleep(Duration::from_millis(100));
                                waited_ms += 100;
                            }
                        }
                    }
                }
            })
            .map_err(|error| format!("spawn capture thread: {error}"))?;
        Ok(WindowsCaptureControl {
            flags,
            join: Some(join),
            wgc: None,
        })
    }
}

fn start_wgc(monitor: Monitor, flags: Arc<CaptureFlags>) -> Result<WindowsCaptureControl, String> {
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
                        let _ = control.stop();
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
    Ok(WindowsCaptureControl {
        flags,
        join: Some(join),
        wgc: None,
    })
}

struct WgcCapture {
    flags: Arc<CaptureFlags>,
    state: Option<WgcState>,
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

unsafe impl Send for WgcCapture {}
unsafe impl Send for WgcState {}

impl GraphicsCaptureApiHandler for WgcCapture {
    type Flags = Arc<CaptureFlags>;
    type Error = WgcError;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            flags: ctx.flags,
            state: None,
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
        if self.state.is_none() {
            self.state = Some(initialize_wgc(frame, &self.flags)?);
        }
        let Some(state) = self.state.as_mut() else {
            return Ok(());
        };
        unsafe {
            frame
                .device_context()
                .CopyResource(&state.texture, frame.as_raw_texture());
        }
        let forced = self.flags.force_keyframe.swap(false, Ordering::Relaxed);
        let keyframe = forced || state.frame_count.is_multiple_of(state.gop);
        let pts_us = capture_host_us.saturating_sub(session_epoch(&self.flags, capture_host_us));
        let pic_type = if keyframe {
            NVencPicType::IDR
        } else {
            NVencPicType::P
        };
        state
            .encoder
            .encode_picture(
                &state.registered,
                &state.bitstream,
                usize::try_from(state.frame_count).unwrap_or(usize::MAX),
                pts_us,
                NVencBufferFormat::ABGR,
                NVencPicStruct::Frame,
                pic_type,
                None,
            )
            .map_err(wgc_nvenc_error)?;
        let lock = state.bitstream.try_lock(true).map_err(wgc_nvenc_error)?;
        let data = lock.as_slice().to_vec();
        drop(lock);
        let send_host_us = host_monotonic_us();
        self.flags
            .sink
            .deliver(&data, keyframe, pts_us, capture_host_us, send_host_us);
        state.frame_count = state.frame_count.saturating_add(1);
        self.last_emit = Some(Instant::now());
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        self.flags.wgc_closed.store(true, Ordering::Relaxed);
        Ok(())
    }
}

fn initialize_wgc(frame: &Frame<'_>, flags: &CaptureFlags) -> Result<WgcState, WgcError> {
    let width = frame.width();
    let height = frame.height();
    let codec_guid = if flags.codec == 2 {
        NV_ENC_CODEC_HEVC_GUID
    } else {
        NV_ENC_CODEC_H264_GUID
    };
    let session: Session<nvenc::session::NeedsConfig> =
        Session::open_dx(frame.device()).map_err(wgc_nvenc_error)?;
    let (session, mut config) = session
        .get_encode_preset_config_ex(
            codec_guid.clone(),
            NV_ENC_PRESET_P3_GUID,
            NVencTuningInfo::LowLatency,
        )
        .map_err(wgc_nvenc_error)?;
    let fps = flags.fps.max(1);
    config.preset_cfg.gop_len = fps.saturating_mul(2);
    config.preset_cfg.frame_interval_p = 1;
    config.preset_cfg.rc_params.rate_control_mode = NVencParamsRcMode::CBR;
    config.preset_cfg.rc_params.average_bit_rate = flags.bitrate_bps;
    let init = InitParams {
        encode_guid: codec_guid,
        preset_guid: NV_ENC_PRESET_P3_GUID,
        resolution: [width, height],
        aspect_ratio: [width, height],
        frame_rate: [fps, 1],
        tuning_info: NVencTuningInfo::LowLatency,
        buffer_format: NVencBufferFormat::ABGR,
        encode_config: &mut config.preset_cfg,
        enable_ptd: true,
        max_encoder_resolution: [width, height],
    };
    let encoder = session.init_encoder(init).map_err(wgc_nvenc_error)?;
    let desc = *frame.desc();
    let mut texture = None;
    unsafe {
        frame
            .device()
            .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
            .map_err(|error| -> WgcError { format!("create WGC texture: {error}").into() })?;
        let texture = texture.ok_or_else(|| -> WgcError {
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

fn wgc_nvenc_error(error: nvenc::sys::result::NVencError) -> WgcError {
    format!("NVENC: {error:?}").into()
}

struct Converter {
    source: ID3D11Texture2D,
    target: ID3D11Texture2D,
    encoder_texture: ID3D11Texture2D,
    staging: ID3D11Texture2D,
    source_is_bgra: bool,
    source_view: ID3D11ShaderResourceView,
    target_view: ID3D11RenderTargetView,
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    rasterizer: ID3D11RasterizerState,
    viewport: D3D11_VIEWPORT,
}

struct EncoderState {
    encoder: Encoder,
    registered: RegisteredResource,
    bitstream: BitStream,
    converter: Converter,
    frame_count: u64,
    gop: u64,
    last_encoded_capture_us: Option<u64>,
    last_log: Instant,
    captured_since_log: u64,
    encoded_since_log: u64,
    encode_us_since_log: u64,
    debugged: bool,
}

fn capture_loop(monitor: Monitor, flags: &CaptureFlags) -> Result<(), Box<dyn Error>> {
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|error| -> Box<dyn Error> { format!("DXGI duplication: {error:?}").into() })?;
    let mut state: Option<EncoderState> = None;
    let frame_interval_us = 1_000_000 / u64::from(flags.fps.max(1));
    let mut timeouts_since_log = 0u64;
    let mut acquired_since_log = 0u64;
    let mut last_acquire_log = Instant::now();
    let mut previous_acquisition_us: Option<u64> = None;

    while !flags.stop.load(Ordering::Relaxed) {
        // Wake before the frame deadline so a static desktop can be refreshed
        // from the last encoded texture. A full 16 ms wait would cap a static
        // 120 fps stream at roughly 60 fps.
        let timeout_ms = 0u32;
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

        let Some(frame) = acquired else {
            // Desktop Duplication only produces a frame when the desktop
            // changes. Re-encode the last texture at the target cadence so a
            // static desktop still streams instead of freezing after one frame.
            if let Some(state) = state.as_mut() {
                let due = state
                    .last_encoded_capture_us
                    .is_none_or(|last| capture_host_us.saturating_sub(last) >= frame_interval_us);
                if due {
                    state.last_encoded_capture_us = Some(capture_host_us);
                    encode_and_send(state, flags, capture_host_us)?;
                }
            }
            if last_acquire_log.elapsed() >= Duration::from_secs(1) {
                tracing::debug!(
                    timeouts = timeouts_since_log,
                    acquired = acquired_since_log,
                    "DXGI duplication reported no new frame for 1s"
                );
                timeouts_since_log = 0;
                acquired_since_log = 0;
                last_acquire_log = Instant::now();
            }
            continue;
        };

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

        if state.is_none() {
            state = Some(initialize_encoder(&frame, flags)?);
        }
        let Some(state) = state.as_mut() else {
            continue;
        };
        let acquisition_gap_us =
            previous_acquisition_us.map_or(0, |previous| capture_host_us.saturating_sub(previous));
        previous_acquisition_us = Some(capture_host_us);
        state.captured_since_log = state.captured_since_log.saturating_add(1);
        if state
            .last_encoded_capture_us
            .is_some_and(|last| capture_host_us.saturating_sub(last) < frame_interval_us)
        {
            continue;
        }
        state.last_encoded_capture_us = Some(capture_host_us);

        copy_frame_to_encoder(state, &frame);
        // Keep the duplication frame alive until the encoder has consumed the
        // copied texture; releasing it first can let the GPU copy race with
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
        drop(frame);
    }
    Ok(())
}

fn copy_frame_to_encoder(
    state: &mut EncoderState,
    frame: &windows_capture::dxgi_duplication_api::DxgiDuplicationFrame<'_>,
) {
    unsafe {
        let context = frame.device_context();
        if state.converter.source_is_bgra {
            context.CopyResource(&state.converter.encoder_texture, frame.texture());
        } else {
            context.CopyResource(&state.converter.source, frame.texture());
            context.OMSetRenderTargets(
                Some(std::slice::from_ref(&Some(
                    state.converter.target_view.clone(),
                ))),
                None,
            );
            context.RSSetViewports(Some(std::slice::from_ref(&state.converter.viewport)));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.RSSetState(Some(&state.converter.rasterizer));
            context.VSSetShader(&state.converter.vertex, None);
            context.PSSetShader(&state.converter.pixel, None);
            context.PSSetShaderResources(
                0,
                Some(std::slice::from_ref(&Some(
                    state.converter.source_view.clone(),
                ))),
            );
            context.PSSetSamplers(
                0,
                Some(std::slice::from_ref(&Some(state.converter.sampler.clone()))),
            );
            context.Draw(3, 0);
            context.CopyResource(&state.converter.encoder_texture, &state.converter.target);
        }
        // The duplication frame is released immediately after this function
        // returns. Flush so the GPU copy is submitted before the source texture
        // can be recycled; without this the encoder can read a black frame.
        context.Flush();
        if !state.debugged {
            state.debugged = true;
            save_debug_target(context, &state.converter, frame.width(), frame.height());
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
    let pic_type = if keyframe {
        NVencPicType::IDR
    } else {
        NVencPicType::P
    };
    let encode_start = Instant::now();
    state
        .encoder
        .encode_picture(
            &state.registered,
            &state.bitstream,
            usize::try_from(state.frame_count).unwrap_or(usize::MAX),
            pts_us,
            NVencBufferFormat::ABGR,
            NVencPicStruct::Frame,
            pic_type,
            None,
        )
        .map_err(nvenc_error)?;
    let lock = state.bitstream.try_lock(true).map_err(nvenc_error)?;
    let data = lock.as_slice().to_vec();
    drop(lock);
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
            frame_bytes = data.len(),
            "capture"
        );
        state.last_log = Instant::now();
        state.captured_since_log = 0;
        state.encoded_since_log = 0;
        state.encode_us_since_log = 0;
    }
    let send_host_us = host_monotonic_us();
    flags
        .sink
        .deliver(&data, keyframe, pts_us, capture_host_us, send_host_us);
    state.frame_count = state.frame_count.saturating_add(1);
    Ok(())
}

fn initialize_encoder(
    frame: &windows_capture::dxgi_duplication_api::DxgiDuplicationFrame<'_>,
    flags: &CaptureFlags,
) -> Result<EncoderState, Box<dyn Error>> {
    let width = frame.width();
    let height = frame.height();
    let codec_guid = if flags.codec == 2 {
        NV_ENC_CODEC_HEVC_GUID
    } else {
        NV_ENC_CODEC_H264_GUID
    };
    let session: Session<nvenc::session::NeedsConfig> =
        Session::open_dx(frame.device()).map_err(nvenc_error)?;
    let (session, mut config) = session
        .get_encode_preset_config_ex(
            codec_guid.clone(),
            NV_ENC_PRESET_P3_GUID,
            NVencTuningInfo::LowLatency,
        )
        .map_err(nvenc_error)?;
    let fps = flags.fps.max(1);
    config.preset_cfg.gop_len = fps.saturating_mul(2);
    config.preset_cfg.frame_interval_p = 1;
    config.preset_cfg.rc_params.rate_control_mode = NVencParamsRcMode::CBR;
    config.preset_cfg.rc_params.average_bit_rate = flags.bitrate_bps;
    let init = InitParams {
        encode_guid: codec_guid,
        preset_guid: NV_ENC_PRESET_P3_GUID,
        resolution: [width, height],
        aspect_ratio: [width, height],
        frame_rate: [fps, 1],
        tuning_info: NVencTuningInfo::LowLatency,
        buffer_format: NVencBufferFormat::ABGR,
        encode_config: &mut config.preset_cfg,
        enable_ptd: true,
        max_encoder_resolution: [width, height],
    };
    let encoder = session.init_encoder(init).map_err(nvenc_error)?;

    let converter = create_converter(frame.device(), frame.texture_desc(), width, height)?;
    let registered = encoder
        .register_resource_dx11(&converter.encoder_texture, NVencBufferFormat::ABGR, 0)
        .map_err(nvenc_error)?;
    let bitstream = encoder.create_bitstream_buffer().map_err(nvenc_error)?;
    Ok(EncoderState {
        encoder,
        registered,
        bitstream,
        converter,
        frame_count: 0,
        gop: u64::from(fps.saturating_mul(2)),
        last_encoded_capture_us: None,
        last_log: Instant::now(),
        captured_since_log: 0,
        encoded_since_log: 0,
        encode_us_since_log: 0,
        debugged: false,
    })
}

fn create_converter(
    device: &ID3D11Device,
    source_desc: &D3D11_TEXTURE2D_DESC,
    width: u32,
    height: u32,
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
    let mut target_texture = None;
    let mut target_render_view = None;
    let mut vertex_shader = None;
    let mut pixel_shader = None;
    let mut sampler = None;
    let mut rasterizer = None;
    unsafe {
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
            .map_err(|error| -> Box<dyn Error> { format!("create FP16 source: {error}").into() })?;
        let source_texture = source_texture.ok_or_else(|| -> Box<dyn Error> {
            "D3D11 did not create the conversion source"
                .to_string()
                .into()
        })?;
        device
            .CreateShaderResourceView(&source_texture, None, Some(&raw mut source_shader_view))
            .map_err(|error| -> Box<dyn Error> { format!("create source SRV: {error}").into() })?;
        let source_view = source_shader_view
            .take()
            .ok_or_else(|| -> Box<dyn Error> { "D3D11 did not create the source SRV".into() })?;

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
            .map_err(|error| -> Box<dyn Error> {
                format!("create BGRA8 target: {error}").into()
            })?;
        let target_texture = target_texture.ok_or_else(|| -> Box<dyn Error> {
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
            .map_err(|error| -> Box<dyn Error> {
                format!("create BGRA8 encoder input: {error}").into()
            })?;
        let encoder_texture = encoder_texture.ok_or_else(|| -> Box<dyn Error> {
            "D3D11 did not create the encoder input".to_string().into()
        })?;
        device
            .CreateRenderTargetView(&target_texture, None, Some(&raw mut target_render_view))
            .map_err(|error| -> Box<dyn Error> { format!("create target RTV: {error}").into() })?;
        let target_view = target_render_view
            .take()
            .ok_or_else(|| -> Box<dyn Error> { "D3D11 did not create the target RTV".into() })?;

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
            .map_err(|error| -> Box<dyn Error> {
                format!("create vertex shader: {error}").into()
            })?;
        device
            .CreatePixelShader(pixel_bytes, None, Some(&raw mut pixel_shader))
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

        let mut staging = None;
        let staging_create = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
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
            .CreateTexture2D(&raw const staging_create, None, Some(&raw mut staging))
            .map_err(|error| -> Box<dyn Error> {
                format!("create debug staging: {error}").into()
            })?;
        let staging = staging.ok_or_else(|| -> Box<dyn Error> {
            "D3D11 did not create debug staging".to_string().into()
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
            .map_err(|error| -> Box<dyn Error> { format!("create rasterizer: {error}").into() })?;

        Ok(Converter {
            source: source_texture,
            target: target_texture,
            encoder_texture,
            staging,
            source_is_bgra: source_desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM,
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

fn save_debug_target(
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    converter: &Converter,
    width: u32,
    height: u32,
) {
    unsafe {
        context.CopyResource(&converter.staging, &converter.target);
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        if context
            .Map(
                &converter.staging,
                0,
                D3D11_MAP_READ,
                0,
                Some(&raw mut mapped),
            )
            .is_err()
        {
            return;
        }
        let row_stride = (usize::try_from(width).unwrap_or(0) * 3 + 3) & !3;
        let image_size = row_stride.saturating_mul(usize::try_from(height).unwrap_or(0));
        let mut bmp = Vec::with_capacity(54 + image_size);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(
            &u32::try_from(54 + image_size)
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&0u16.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&i32::try_from(width).unwrap_or(i32::MAX).to_le_bytes());
        bmp.extend_from_slice(&i32::try_from(height).unwrap_or(i32::MAX).to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&u32::try_from(image_size).unwrap_or(u32::MAX).to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&2835i32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        let source = mapped.pData.cast::<u8>();
        for y in (0..height).rev() {
            let row = source.add(usize::try_from(y * mapped.RowPitch).unwrap_or(0));
            for x in 0..width {
                let offset = usize::try_from(x * 4).unwrap_or(0);
                bmp.push(*row.add(offset + 2));
                bmp.push(*row.add(offset + 1));
                bmp.push(*row.add(offset));
            }
            while bmp.len() % 4 != 0 {
                bmp.push(0);
            }
        }
        context.Unmap(&converter.staging, 0);
        let _ = std::fs::write(
            r"C:\Users\abdul\AppData\Local\Temp\opencode\converter-target.bmp",
            bmp,
        );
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
) -> Result<ID3DBlob, Box<dyn Error>> {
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
    .map_err(|error| -> Box<dyn Error> {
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
    blob.ok_or_else(|| -> Box<dyn Error> { "D3DCompile returned no shader".into() })
}

fn nvenc_error(error: nvenc::sys::result::NVencError) -> Box<dyn Error> {
    format!("NVENC: {error:?}").into()
}

pub fn host_monotonic_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}
