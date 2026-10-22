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
use std::sync::atomic::{AtomicBool, Ordering};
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
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows_capture::dxgi_duplication_api::{DxgiDuplicationApi, DxgiDuplicationFormat};
use windows_capture::monitor::Monitor;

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
    pub sink: Arc<dyn FrameSink>,
    pub fps: u32,
    pub bitrate_bps: u32,
    pub codec: u8,
}

pub struct WindowsCaptureControl {
    flags: Arc<CaptureFlags>,
    join: Option<JoinHandle<()>>,
}

impl WindowsCaptureControl {
    pub fn stop(mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for WindowsCaptureControl {
    fn drop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

pub struct WindowsCapture;

impl WindowsCapture {
    pub fn start(
        monitor: Monitor,
        flags: Arc<CaptureFlags>,
    ) -> Result<WindowsCaptureControl, String> {
        let thread_flags = Arc::clone(&flags);
        let join = thread::Builder::new()
            .name("opv2-win-capture".to_string())
            .spawn(move || {
                if let Err(error) = capture_loop(monitor, &thread_flags) {
                    tracing::error!(%error, "capture thread stopped");
                    thread_flags.stop.store(true, Ordering::Relaxed);
                }
            })
            .map_err(|error| format!("spawn capture thread: {error}"))?;
        Ok(WindowsCaptureControl {
            flags,
            join: Some(join),
        })
    }
}

struct EncoderState {
    encoder: Encoder,
    registered: RegisteredResource,
    bitstream: BitStream,
    texture: ID3D11Texture2D,
    frame_count: u64,
    gop: u64,
    last_encoded_capture_us: Option<u64>,
    epoch_us: Option<u64>,
    last_log: Instant,
    captured_since_log: u64,
    encoded_since_log: u64,
    encode_us_since_log: u64,
}

fn capture_loop(monitor: Monitor, flags: &CaptureFlags) -> Result<(), Box<dyn Error>> {
    let mut dup = DxgiDuplicationApi::new_options(monitor, &[DxgiDuplicationFormat::Bgra8])
        .map_err(|error| -> Box<dyn Error> { format!("DXGI duplication: {error:?}").into() })?;
    let mut state: Option<EncoderState> = None;
    let frame_interval_us = (1_000_000 / u64::from(flags.fps.max(1))).saturating_mul(9) / 10;

    while !flags.stop.load(Ordering::Relaxed) {
        let frame = match dup.acquire_next_frame(16) {
            Ok(frame) => frame,
            Err(windows_capture::dxgi_duplication_api::Error::Timeout) => continue,
            Err(error) => return Err(format!("acquire frame: {error:?}").into()),
        };
        let capture_host_us = host_monotonic_us();
        if state.is_none() {
            state = Some(initialize_encoder(&frame, flags)?);
        }
        let Some(state) = state.as_mut() else {
            continue;
        };
        state.captured_since_log = state.captured_since_log.saturating_add(1);
        if state.epoch_us.is_none() {
            state.epoch_us = Some(capture_host_us);
        }
        if state
            .last_encoded_capture_us
            .is_some_and(|last| capture_host_us.saturating_sub(last) < frame_interval_us)
        {
            continue;
        }
        state.last_encoded_capture_us = Some(capture_host_us);

        unsafe {
            frame
                .device_context()
                .CopyResource(&state.texture, frame.texture());
        }
        drop(frame);

        let forced = flags.force_keyframe.swap(false, Ordering::Relaxed);
        let keyframe = forced || state.frame_count % state.gop == 0;
        let pts_us = capture_host_us.saturating_sub(state.epoch_us.unwrap_or(capture_host_us));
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
                encode_ms = state.encode_us_since_log as f64
                    / 1_000.0
                    / state.encoded_since_log.max(1) as f64,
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
    }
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

    let desc = *frame.texture_desc();
    let mut texture = None;
    unsafe {
        frame
            .device()
            .CreateTexture2D(&raw const desc, None, Some(&raw mut texture))
            .map_err(|error| -> Box<dyn Error> { format!("create NVENC texture: {error}").into() })?;
    }
    let texture = texture.ok_or_else(|| -> Box<dyn Error> {
        "D3D11 did not return a capture texture".to_string().into()
    })?;
    unsafe {
        frame
            .device_context()
            .CopyResource(&texture, frame.texture());
    }
    let registered = encoder
        .register_resource_dx11(&texture, NVencBufferFormat::ABGR, 0)
        .map_err(nvenc_error)?;
    let bitstream = encoder.create_bitstream_buffer().map_err(nvenc_error)?;
    Ok(EncoderState {
        encoder,
        registered,
        bitstream,
        texture,
        frame_count: 0,
        gop: u64::from(fps.saturating_mul(2)),
        last_encoded_capture_us: None,
        epoch_us: None,
        last_log: Instant::now(),
        captured_since_log: 0,
        encoded_since_log: 0,
        encode_us_since_log: 0,
    })
}

fn nvenc_error(error: nvenc::sys::result::NVencError) -> Box<dyn Error> {
    format!("NVENC: {error:?}").into()
}

pub fn host_monotonic_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX)
}
