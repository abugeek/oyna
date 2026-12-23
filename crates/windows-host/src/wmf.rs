//! Windows Media Foundation (WMF) hardware and software video encoders.
//!
//! Provides:
//! - Hardware MFT probing (`MFTEnumEx` with `MFT_ENUM_FLAG_HARDWARE`) across
//!   NVIDIA, AMD, Intel, and Qualcomm GPUs for H.264, HEVC, and AV1.
//! - [`WmfHardwareEncoder`]: zero-copy D3D11 GPU path using
//!   `IMFDXGIDeviceManager` + `ID3D11VideoProcessor` (BGRA8 -> NV12 on GPU) +
//!   hardware encoder MFT (`MFCreateDXGISurfaceBuffer`), avoiding CPU readback.
//! - [`WmfH264Encoder`]: universal software CPU fallback (`CLSID_MSH264EncoderMFT`)
//!   for headless VMs or environments without a hardware encoder.

#![allow(unsafe_code)]
#![allow(clippy::cast_sign_loss)]
#![allow(clippy::cast_possible_wrap)]

use std::error::Error;
use std::ffi::c_void;
use std::mem::ManuallyDrop;

use oyna_transport::codec::{Codec, CodecSet};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11Texture2D, ID3D11VideoContext,
    ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_RATIONAL, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, CLSID_MSH264EncoderMFT, CODECAPI_AVEncCommonMeanBitRate,
    CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFAttributes, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFSample,
    IMFTransform, MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, METransformHaveOutput,
    METransformNeedInput, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFSTARTUP_NOSOCKET,
    MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_MESSAGE_COMMAND_DRAIN, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_INFO, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx,
    MFVideoFormat_AV1, MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12,
    eAVEncCommonRateControlMode_CBR,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, Interface};

/// GUID: MFSampleExtension_CleanPoint {9CDF01D8-A0F0-4341-895B-B41C7D32D67F}
const MF_SAMPLE_EXTENSION_CLEAN_POINT: GUID =
    GUID::from_u128(0x9cdf01d8_a0f0_4341_895b_b41c7d32d67f);

fn codec_subtype(codec: u8) -> GUID {
    match codec {
        2 => MFVideoFormat_HEVC,
        3 => MFVideoFormat_AV1,
        _ => MFVideoFormat_H264,
    }
}

/// Probes Windows Media Foundation for hardware video encoders (`MFT_ENUM_FLAG_HARDWARE`)
/// across all installed GPUs (AMD AMF, Intel QuickSync, NVIDIA, Qualcomm).
pub fn probe_wmf_hardware_codecs() -> CodecSet {
    let mut set = CodecSet::EMPTY;
    // SAFETY: Initializes COM/MF for the current thread, queries hardware MFTs, and balances MFStartup with MFShutdown.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
            return set;
        }
        for (codec, subtype) in [
            (Codec::H264, MFVideoFormat_H264),
            (Codec::Hevc, MFVideoFormat_HEVC),
            (Codec::Av1, MFVideoFormat_AV1),
        ] {
            if has_hardware_mft(subtype) {
                set = set.with(codec);
            }
        }
        let _ = MFShutdown();
    }
    set
}

unsafe fn has_hardware_mft(output_subtype: GUID) -> bool {
    let output_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: output_subtype,
    };
    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
    // SAFETY: `output_info`, `activates`, and `count` are valid pointers for the duration of MFTEnumEx.
    let res = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&raw const output_info),
            &raw mut activates,
            &raw mut count,
        )
    };
    if res.is_err() || activates.is_null() {
        return false;
    }
    // SAFETY: MFTEnumEx allocated `count` IMFActivate entries via CoTaskMemAlloc; we release each COM pointer then free the array.
    unsafe {
        let slice = std::slice::from_raw_parts_mut(activates, count as usize);
        for slot in slice {
            let _ = slot.take();
        }
        CoTaskMemFree(Some(activates.cast::<c_void>()));
    }
    count > 0
}

/// Check if Windows Media Foundation H.264 encoder MFT is available.
pub fn is_wmf_available() -> bool {
    // SAFETY: Initializes COM on the current thread and shuts down Media Foundation cleanly.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
            return false;
        }
        let encoder: Result<IMFTransform, _> =
            CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER);
        let available = encoder.is_ok();
        let _ = MFShutdown();
        available
    }
}

/// Zero-copy D3D11 hardware video encoder backed by WMF Hardware MFTs
/// (AMD AMF/VCE, Intel QuickSync, NVIDIA, Qualcomm) and `ID3D11VideoProcessor`
/// for GPU-side BGRA8 -> NV12 conversion.
pub struct WmfHardwareEncoder {
    transform: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    _device_manager: IMFDXGIDeviceManager,
    video_context: ID3D11VideoContext,
    video_processor: ID3D11VideoProcessor,
    _vp_enum: ID3D11VideoProcessorEnumerator,
    input_view: ID3D11VideoProcessorInputView,
    output_view: ID3D11VideoProcessorOutputView,
    nv12_texture: ID3D11Texture2D,
    codec: u8,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    output_stream_info: MFT_OUTPUT_STREAM_INFO,
    output_scratch: Vec<u8>,
}

impl std::fmt::Debug for WmfHardwareEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WmfHardwareEncoder")
            .field("codec", &self.codec)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("bitrate_bps", &self.bitrate_bps)
            .field("async_mft", &self.event_gen.is_some())
            .finish_non_exhaustive()
    }
}

impl WmfHardwareEncoder {
    /// Creates a GPU-accelerated hardware MFT encoder bound to `device` and `bgra_source`.
    pub fn new(
        device: &ID3D11Device,
        bgra_source: &ID3D11Texture2D,
        codec: u8,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let width = width.max(2) & !1;
        let height = height.max(2) & !1;
        let fps = fps.max(1);
        let bitrate_bps = bitrate_bps.max(100_000);
        let subtype = codec_subtype(codec);

        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;

            let init_result = (|| -> Result<Self, Box<dyn Error>> {
                // 1. Create DXGI Device Manager bound to the capture D3D11 device.
                let mut reset_token = 0u32;
                let mut device_manager: Option<IMFDXGIDeviceManager> = None;
                MFCreateDXGIDeviceManager(&raw mut reset_token, &raw mut device_manager)?;
                let device_manager =
                    device_manager.ok_or("MFCreateDXGIDeviceManager returned null")?;
                device_manager.ResetDevice(device, reset_token)?;

                // 2. Create GPU BGRA8 -> NV12 VideoProcessor & NV12 render-target texture.
                let video_device: ID3D11VideoDevice = device.cast()?;
                let immediate_ctx = device.GetImmediateContext()?;
                let video_context: ID3D11VideoContext = immediate_ctx.cast()?;

                let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                    InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                    InputFrameRate: DXGI_RATIONAL {
                        Numerator: fps,
                        Denominator: 1,
                    },
                    InputWidth: width,
                    InputHeight: height,
                    OutputFrameRate: DXGI_RATIONAL {
                        Numerator: fps,
                        Denominator: 1,
                    },
                    OutputWidth: width,
                    OutputHeight: height,
                    Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                };
                let vp_enum =
                    video_device.CreateVideoProcessorEnumerator(&raw const content_desc)?;
                let video_processor = video_device.CreateVideoProcessor(&vp_enum, 0)?;

                let nv12_desc = D3D11_TEXTURE2D_DESC {
                    Width: width,
                    Height: height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_NV12,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let mut nv12_texture = None;
                device.CreateTexture2D(&raw const nv12_desc, None, Some(&raw mut nv12_texture))?;
                let nv12_texture = nv12_texture.ok_or("Failed to create GPU NV12 texture")?;

                let input_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut input_view = None;
                video_device.CreateVideoProcessorInputView(
                    bgra_source,
                    &vp_enum,
                    &raw const input_view_desc,
                    Some(&raw mut input_view),
                )?;
                let input_view = input_view.ok_or("Failed to create VideoProcessorInputView")?;

                let output_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut output_view = None;
                video_device.CreateVideoProcessorOutputView(
                    &nv12_texture,
                    &vp_enum,
                    &raw const output_view_desc,
                    Some(&raw mut output_view),
                )?;
                let output_view = output_view.ok_or("Failed to create VideoProcessorOutputView")?;

                // 3. Enumerate & activate hardware encoder MFTs in priority order.
                let output_info = MFT_REGISTER_TYPE_INFO {
                    guidMajorType: MFMediaType_Video,
                    guidSubtype: subtype,
                };
                let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
                let mut count = 0u32;
                let flags = MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER;
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    None,
                    Some(&raw const output_info),
                    &raw mut activates,
                    &raw mut count,
                )?;
                if activates.is_null() || count == 0 {
                    return Err("no hardware WMF video encoder MFT found".into());
                }

                let mut chosen_mft: Option<(IMFTransform, Option<IMFMediaEventGenerator>)> = None;
                let slice = std::slice::from_raw_parts_mut(activates, count as usize);
                for slot in slice.iter_mut() {
                    let Some(activate) = slot.take() else {
                        continue;
                    };
                    let Ok(transform) = activate.ActivateObject::<IMFTransform>() else {
                        let _ = activate.ShutdownObject();
                        continue;
                    };
                    if let Ok(setup) = configure_hardware_mft(
                        &transform,
                        &device_manager,
                        subtype,
                        width,
                        height,
                        fps,
                        bitrate_bps,
                    ) {
                        chosen_mft = Some((transform, setup));
                        break;
                    }
                    let _ = activate.ShutdownObject();
                }
                for slot in slice.iter_mut() {
                    let _ = slot.take();
                }
                CoTaskMemFree(Some(activates.cast::<c_void>()));

                let (transform, event_gen) = chosen_mft
                    .ok_or("hardware WMF encoder MFTs rejected D3D11/NV12 configuration")?;

                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                let output_stream_info = transform.GetOutputStreamInfo(0)?;

                Ok(Self {
                    transform,
                    event_gen,
                    _device_manager: device_manager,
                    video_context,
                    video_processor,
                    _vp_enum: vp_enum,
                    input_view,
                    output_view,
                    nv12_texture,
                    codec,
                    width,
                    height,
                    fps,
                    bitrate_bps,
                    output_stream_info,
                    output_scratch: Vec::with_capacity(256 * 1024),
                })
            })();

            if init_result.is_err() {
                let _ = MFShutdown();
            }
            init_result
        }
    }

    /// Reconfigures bitrate and/or FPS dynamically on the underlying `ICodecAPI`.
    pub fn reconfigure(&mut self, fps: u32, bitrate_bps: u32) {
        self.fps = fps.max(1);
        self.bitrate_bps = bitrate_bps.max(100_000);
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            if let Ok(codec_api) = self.transform.cast::<ICodecAPI>() {
                let _ = codec_api.SetValue(
                    &CODECAPI_AVEncCommonMeanBitRate,
                    &VARIANT::from(self.bitrate_bps),
                );
                let _ = codec_api.SetValue(
                    &CODECAPI_AVEncMPVGOPSize,
                    &VARIANT::from(self.fps.saturating_mul(2)),
                );
            }
        }
    }

    /// Converts the bound `bgra_source` D3D11 texture to NV12 on the GPU and
    /// encodes one frame, returning a borrowed slice of `self.output_scratch`.
    pub fn encode_d3d11(
        &mut self,
        pts_us: u64,
        force_keyframe: bool,
    ) -> Result<(&[u8], bool), Box<dyn Error>> {
        self.output_scratch.clear();
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        // SAFETY: Runs GPU VideoProcessorBlt into `nv12_texture`, wraps it via MFCreateDXGISurfaceBuffer, and drives the MFT.
        unsafe {
            // 1. GPU BGRA8 -> NV12 color conversion via ID3D11VideoProcessor.
            let rect = RECT {
                left: 0,
                top: 0,
                right: self.width as i32,
                bottom: self.height as i32,
            };
            self.video_context.VideoProcessorSetStreamSourceRect(
                &self.video_processor,
                0,
                true,
                Some(&raw const rect),
            );
            self.video_context.VideoProcessorSetStreamDestRect(
                &self.video_processor,
                0,
                true,
                Some(&raw const rect),
            );
            let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: std::ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(Some(self.input_view.clone())),
                ppFutureSurfaces: std::ptr::null_mut(),
                ppPastSurfacesRight: std::ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: std::ptr::null_mut(),
            }];
            let blt_res = self.video_context.VideoProcessorBlt(
                &self.video_processor,
                &self.output_view,
                0,
                &streams,
            );
            // Release ManuallyDrop input view ref regardless of Blt result.
            ManuallyDrop::drop(&mut streams[0].pInputSurface);
            ManuallyDrop::drop(&mut streams[0].pInputSurfaceRight);
            blt_res?;

            // 2. Wrap the GPU NV12 texture in a zero-copy IMFSample.
            let surface: IDXGISurface = self.nv12_texture.cast()?;
            let media_buffer: IMFMediaBuffer =
                MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &surface, 0, false)?;
            let input_sample: IMFSample = MFCreateSample()?;
            input_sample.AddBuffer(&media_buffer)?;

            let sample_time_hns = (pts_us as i64).saturating_mul(10);
            let sample_duration_hns = 10_000_000i64 / i64::from(self.fps).max(1);
            input_sample.SetSampleTime(sample_time_hns)?;
            input_sample.SetSampleDuration(sample_duration_hns)?;

            if force_keyframe {
                let _ = input_sample.SetUINT32(&MF_SAMPLE_EXTENSION_CLEAN_POINT, 1);
                if let Ok(codec_api) = self.transform.cast::<ICodecAPI>() {
                    let _ =
                        codec_api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
                }
            }

            // 3. Drive sync or async MFT.
            if let Some(event_gen) = self.event_gen.clone() {
                loop {
                    let event = event_gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))?;
                    let event_type = event.GetType()?;
                    if event_type == METransformNeedInput.0 as u32 {
                        self.transform.ProcessInput(0, &input_sample, 0)?;
                        break;
                    } else if event_type == METransformHaveOutput.0 as u32 {
                        let _ = self.drain_one_output()?;
                    }
                }
                let mut is_key = false;
                loop {
                    let event = event_gen.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))?;
                    let event_type = event.GetType()?;
                    if event_type == METransformHaveOutput.0 as u32 {
                        is_key |= self.drain_one_output()?;
                        break;
                    }
                }
                return Ok((&self.output_scratch, is_key));
            }

            self.transform.ProcessInput(0, &input_sample, 0)?;
            let is_key = self.drain_one_output()?;
            Ok((&self.output_scratch, is_key))
        }
    }

    unsafe fn drain_one_output(&mut self) -> Result<bool, Box<dyn Error>> {
        let provides_samples =
            (self.output_stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
        // SAFETY: Allocates or requests an MFT output sample, invokes ProcessOutput, locks the contiguous buffer, and releases ManuallyDrop fields.
        unsafe {
            let allocated_sample = if provides_samples {
                None
            } else {
                let buffer_size = (self.output_stream_info.cbSize as usize).max(256 * 1024);
                let out_buf: IMFMediaBuffer = MFCreateMemoryBuffer(buffer_size as u32)?;
                let out_sample: IMFSample = MFCreateSample()?;
                out_sample.AddBuffer(&out_buf)?;
                Some(out_sample)
            };

            let mut output_data_buffer = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(allocated_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let process_res = self.transform.ProcessOutput(
                0,
                std::slice::from_mut(&mut output_data_buffer),
                &raw mut status,
            );
            let out_sample = ManuallyDrop::take(&mut output_data_buffer.pSample);
            let _out_events = ManuallyDrop::take(&mut output_data_buffer.pEvents);

            if process_res.is_err() {
                return Ok(false);
            }
            let Some(sample) = out_sample else {
                return Ok(false);
            };

            let clean_point = sample
                .GetUINT32(&MF_SAMPLE_EXTENSION_CLEAN_POINT)
                .unwrap_or(0)
                == 1;
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut out_ptr = std::ptr::null_mut();
            let mut out_len = 0u32;
            buffer.Lock(&raw mut out_ptr, None, Some(&raw mut out_len))?;
            let mut is_key = clean_point;
            if !out_ptr.is_null() && out_len > 0 {
                let slice = std::slice::from_raw_parts(out_ptr, out_len as usize);
                self.output_scratch.extend_from_slice(slice);
                is_key |= is_keyframe_for_codec(self.codec, slice);
            }
            buffer.Unlock()?;
            Ok(is_key)
        }
    }
}

impl Drop for WmfHardwareEncoder {
    fn drop(&mut self) {
        // SAFETY: Signals end-of-stream to the MFT and balances MFStartup with MFShutdown.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = MFShutdown();
        }
    }
}

unsafe fn configure_hardware_mft(
    transform: &IMFTransform,
    device_manager: &IMFDXGIDeviceManager,
    output_subtype: GUID,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> Result<Option<IMFMediaEventGenerator>, Box<dyn Error>> {
    // SAFETY: Caller passes valid live COM interfaces for `transform` and `device_manager`.
    unsafe {
        let attrs: IMFAttributes = transform.GetAttributes()?;
        let is_async = attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0;
        if is_async {
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        }
        let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

        let manager_ptr = device_manager.as_raw() as usize;
        transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager_ptr)?;

        if let Ok(codec_api) = transform.cast::<ICodecAPI>() {
            let _ = codec_api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
            let _ = codec_api.SetValue(
                &CODECAPI_AVEncCommonRateControlMode,
                &VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32),
            );
            let _ = codec_api.SetValue(
                &CODECAPI_AVEncCommonMeanBitRate,
                &VARIANT::from(bitrate_bps),
            );
            let _ = codec_api.SetValue(
                &CODECAPI_AVEncMPVGOPSize,
                &VARIANT::from(fps.saturating_mul(2)),
            );
        }

        let output_type = MFCreateMediaType()?;
        output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        output_type.SetGUID(&MF_MT_SUBTYPE, &raw const output_subtype)?;
        output_type.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(width) << 32) | u64::from(height),
        )?;
        output_type.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
        output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
        output_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
        transform.SetOutputType(0, &output_type, 0)?;

        let input_type = MFCreateMediaType()?;
        input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        input_type.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(width) << 32) | u64::from(height),
        )?;
        input_type.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
        input_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?;
        transform.SetInputType(0, &input_type, 0)?;

        let event_gen = if is_async {
            Some(transform.cast::<IMFMediaEventGenerator>()?)
        } else {
            None
        };
        Ok(event_gen)
    }
}

/// Windows Media Foundation H.264 Software Encoder (`CLSID_MSH264EncoderMFT`).
pub struct WmfH264Encoder {
    transform: IMFTransform,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    nv12_buffer: Vec<u8>,
    output_stream_info: MFT_OUTPUT_STREAM_INFO,
    frame_index: u64,
}

impl std::fmt::Debug for WmfH264Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WmfH264Encoder")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("bitrate_bps", &self.bitrate_bps)
            .field("frame_index", &self.frame_index)
            .finish_non_exhaustive()
    }
}

impl WmfH264Encoder {
    /// Initialize WMF H.264 encoder MFT.
    pub fn new(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    ) -> Result<Self, Box<dyn Error>> {
        let width = width.max(2) & !1;
        let height = height.max(2) & !1;
        let fps = fps.max(1);
        let bitrate_bps = bitrate_bps.max(100_000);

        // SAFETY: Instantiates MFT and configures standard input/output media types.
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET)?;

            let transform: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;

            // 1. Output Media Type (H.264 Annex-B)
            let output_type = MFCreateMediaType()?;
            output_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            output_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            output_type.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(width) << 32) | u64::from(height),
            )?;
            output_type.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
            output_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
            output_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?; // Progressive

            transform.SetOutputType(0, &output_type, 0)?;

            // 2. Input Media Type (NV12)
            let input_type = MFCreateMediaType()?;
            input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            input_type.SetUINT64(
                &MF_MT_FRAME_SIZE,
                (u64::from(width) << 32) | u64::from(height),
            )?;
            input_type.SetUINT64(&MF_MT_FRAME_RATE, (u64::from(fps) << 32) | 1)?;
            input_type.SetUINT32(&MF_MT_INTERLACE_MODE, 2)?; // Progressive

            transform.SetInputType(0, &input_type, 0)?;

            // 3. Notify streaming start
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let output_stream_info = transform.GetOutputStreamInfo(0)?;

            let nv12_size = (width as usize) * (height as usize) * 3 / 2;
            let nv12_buffer = vec![0u8; nv12_size];

            Ok(Self {
                transform,
                width,
                height,
                fps,
                bitrate_bps,
                nv12_buffer,
                output_stream_info,
                frame_index: 0,
            })
        }
    }

    /// Encodes a BGRA frame into H.264 Annex-B NAL units.
    pub fn encode(
        &mut self,
        bgra_data: &[u8],
        pts_us: u64,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool), Box<dyn Error>> {
        let width = self.width as usize;
        let height = self.height as usize;
        let expected_bgra_len = width * height * 4;

        if bgra_data.len() < expected_bgra_len {
            return Err(format!(
                "BGRA buffer too small: expected {}, got {}",
                expected_bgra_len,
                bgra_data.len()
            )
            .into());
        }

        // 1. Convert BGRA to NV12 in-place in scratch buffer
        convert_bgra_to_nv12(bgra_data, &mut self.nv12_buffer, width, height);

        // SAFETY: Locks internal memory buffer, copies raw NV12 bytes, feeds MFT input, and retrieves output.
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            // 2. Wrap NV12 buffer into an IMFSample
            let media_buffer: IMFMediaBuffer = MFCreateMemoryBuffer(self.nv12_buffer.len() as u32)?;
            let mut ptr = std::ptr::null_mut();
            media_buffer.Lock(&raw mut ptr, None, None)?;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(
                    self.nv12_buffer.as_ptr(),
                    ptr,
                    self.nv12_buffer.len(),
                );
            }
            media_buffer.Unlock()?;
            media_buffer.SetCurrentLength(self.nv12_buffer.len() as u32)?;

            let input_sample: IMFSample = MFCreateSample()?;
            input_sample.AddBuffer(&media_buffer)?;

            // Convert microseconds to 100-nanosecond units (HNS)
            let sample_time_hns = (pts_us as i64).saturating_mul(10);
            let sample_duration_hns = 10_000_000i64 / i64::from(self.fps).max(1);
            input_sample.SetSampleTime(sample_time_hns)?;
            input_sample.SetSampleDuration(sample_duration_hns)?;

            if force_keyframe {
                let _ = input_sample.SetUINT32(&MF_SAMPLE_EXTENSION_CLEAN_POINT, 1);
            }

            // 3. Submit input to encoder MFT
            self.transform.ProcessInput(0, &input_sample, 0)?;

            // 4. Retrieve encoded output samples
            let buffer_size = (self.output_stream_info.cbSize as usize).max(65536);
            let out_media_buffer: IMFMediaBuffer = MFCreateMemoryBuffer(buffer_size as u32)?;
            let out_sample: IMFSample = MFCreateSample()?;
            out_sample.AddBuffer(&out_media_buffer)?;

            let mut output_data_buffer = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(Some(out_sample.clone())),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };

            let mut status = 0u32;
            let mut encoded_bytes = Vec::new();
            let mut is_keyframe = false;

            let process_res = self.transform.ProcessOutput(
                0,
                std::slice::from_mut(&mut output_data_buffer),
                &raw mut status,
            );
            let _ = ManuallyDrop::take(&mut output_data_buffer.pSample);
            let _ = ManuallyDrop::take(&mut output_data_buffer.pEvents);

            if process_res.is_ok() {
                let mut out_ptr = std::ptr::null_mut();
                let mut out_len = 0u32;
                out_media_buffer.Lock(&raw mut out_ptr, None, Some(&raw mut out_len))?;
                if !out_ptr.is_null() && out_len > 0 {
                    let slice = std::slice::from_raw_parts(out_ptr, out_len as usize);
                    encoded_bytes.extend_from_slice(slice);
                    is_keyframe = is_h264_keyframe(slice)
                        || out_sample
                            .GetUINT32(&MF_SAMPLE_EXTENSION_CLEAN_POINT)
                            .unwrap_or(0)
                            == 1;
                }
                out_media_buffer.Unlock()?;
            }

            self.frame_index = self.frame_index.saturating_add(1);
            Ok((encoded_bytes, is_keyframe))
        }
    }

    /// Flushes any pending output from the encoder MFT.
    pub fn flush(&mut self) {
        // SAFETY: Sends flush command message to the underlying encoder MFT.
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

impl Drop for WmfH264Encoder {
    fn drop(&mut self) {
        // SAFETY: Notifies end of stream and shuts down Media Foundation.
        // SAFETY: `device` and `bgra_source` are live D3D11 COM objects on the same device; all out-pointers and descriptors live on the stack.
        // SAFETY: Queries ICodecAPI on the live MFT and updates bitrate/GOP variants.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = MFShutdown();
        }
    }
}

/// Converts a BGRA buffer to NV12.
///
/// NV12 format:
/// - Y plane: width * height bytes (full resolution luma)
/// - UV plane: (width * height) / 2 bytes (2x2 subsampled interleaved U and V pairs)
pub fn convert_bgra_to_nv12(bgra: &[u8], nv12: &mut [u8], width: usize, height: usize) {
    let y_plane_size = width * height;
    let uv_plane_offset = y_plane_size;

    // Fast integer coefficients (ITU-R BT.601)
    for y in 0..height {
        let row_offset_bgra = y * width * 4;
        let row_offset_y = y * width;
        let is_even_row = (y & 1) == 0;
        let uv_row_offset = uv_plane_offset + (y >> 1) * width;

        for x in 0..width {
            let px = row_offset_bgra + (x * 4);
            let b = i32::from(bgra[px]);
            let g = i32::from(bgra[px + 1]);
            let r = i32::from(bgra[px + 2]);

            // Y = ( ( 66 * R + 129 * G +  25 * B + 128) >> 8) +  16
            let y_val = ((66 * r + 129 * g + 25 * b + 128) >> 8) + 16;
            nv12[row_offset_y + x] = y_val.clamp(16, 235) as u8;

            // 2x2 subsampling for UV plane
            if is_even_row && (x & 1) == 0 {
                // U = ( ( -38 * R -  74 * G + 112 * B + 128) >> 8) + 128
                // V = ( ( 112 * R -  94 * G -  18 * B + 128) >> 8) + 128
                let u_val = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
                let v_val = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;

                let uv_idx = uv_row_offset + x;
                if uv_idx + 1 < nv12.len() {
                    nv12[uv_idx] = u_val.clamp(16, 240) as u8;
                    nv12[uv_idx + 1] = v_val.clamp(16, 240) as u8;
                }
            }
        }
    }
}

/// Checks whether an encoded Annex-B / OBU access unit contains a keyframe.
pub fn is_keyframe_for_codec(codec: u8, data: &[u8]) -> bool {
    match codec {
        2 => is_hevc_keyframe(data),
        3 => false, // AV1 hardware MFTs set MFSampleExtension_CleanPoint.
        _ => is_h264_keyframe(data),
    }
}

/// Scans H.264 Annex-B byte stream for keyframe NAL units (NAL type 5 = IDR, 7 = SPS).
pub fn is_h264_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            let nal_start = if data[i + 2] == 1 {
                i + 3
            } else if data[i + 2] == 0 && data[i + 3] == 1 {
                i + 4
            } else {
                i += 1;
                continue;
            };

            if nal_start < data.len() {
                let nal_type = data[nal_start] & 0x1F;
                if nal_type == 5 || nal_type == 7 {
                    return true;
                }
            }
            i = nal_start;
        } else {
            i += 1;
        }
    }
    false
}

/// Scans HEVC Annex-B byte stream for IRAP/VPS NAL units (types 16..=21 or 32).
fn is_hevc_keyframe(data: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            let nal_start = if data[i + 2] == 1 {
                i + 3
            } else if data[i + 2] == 0 && data[i + 3] == 1 {
                i + 4
            } else {
                i += 1;
                continue;
            };

            if nal_start < data.len() {
                let nal_type = (data[nal_start] >> 1) & 0x3F;
                if (16..=21).contains(&nal_type) || nal_type == 32 {
                    return true;
                }
            }
            i = nal_start;
        } else {
            i += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wmf_encoder_available() {
        assert!(
            is_wmf_available(),
            "Windows Media Foundation H.264 MFT should be available on Windows 10/11"
        );
    }

    #[test]
    fn test_bgra_to_nv12_conversion() {
        let width = 16;
        let height = 16;
        let bgra = vec![128u8; width * height * 4];
        let mut nv12 = vec![0u8; width * height * 3 / 2];

        convert_bgra_to_nv12(&bgra, &mut nv12, width, height);

        assert!(nv12[0] > 100 && nv12[0] < 140);
        let uv_offset = width * height;
        assert!(nv12[uv_offset] > 110 && nv12[uv_offset] < 145);
    }

    #[test]
    fn test_wmf_encoder_init_and_encode() {
        let width = 320;
        let height = 240;
        let mut encoder = match WmfH264Encoder::new(width, height, 30, 2_000_000) {
            Ok(enc) => enc,
            Err(e) => panic!("Failed to initialize WMF encoder: {e}"),
        };

        let bgra = vec![200u8; (width * height * 4) as usize];
        let res = encoder.encode(&bgra, 0, true);
        assert!(res.is_ok(), "Encoding frame 0 failed: {:?}", res.err());

        for i in 1..15 {
            let pts_us = i * 33_333;
            let res = encoder.encode(&bgra, pts_us, false);
            assert!(res.is_ok(), "Encoding frame {i} failed: {:?}", res.err());
        }
    }

    #[test]
    fn test_wmf_hardware_probe_and_d3d11_encode() {
        use windows::Win32::Foundation::HMODULE;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::{
            D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        use windows::Win32::Graphics::Dxgi::IDXGIAdapter;

        let codecs = probe_wmf_hardware_codecs();
        eprintln!(
            "WMF hardware codecs: h264={} hevc={} av1={}",
            codecs.contains(Codec::H264),
            codecs.contains(Codec::Hevc),
            codecs.contains(Codec::Av1),
        );

        let mut device = None;
        // SAFETY: `device` is a valid out-pointer for D3D11CreateDevice.
        let created = unsafe {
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
        };
        let Ok(()) = created else {
            return;
        };
        let Some(device) = device else {
            return;
        };
        if !codecs.contains(Codec::H264) {
            return;
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 320,
            Height: 240,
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
        let mut tex = None;
        // SAFETY: `desc` and `tex` are valid for CreateTexture2D.
        unsafe {
            device
                .CreateTexture2D(&raw const desc, None, Some(&raw mut tex))
                .expect("CreateTexture2D");
        }
        let tex = tex.expect("texture");
        match WmfHardwareEncoder::new(&device, &tex, 1, 320, 240, 30, 2_000_000) {
            Ok(mut enc) => {
                let (frame0, key0) = enc.encode_d3d11(0, true).expect("encode frame 0");
                assert!(!frame0.is_empty(), "frame 0 should emit Annex-B bytes");
                assert!(key0, "frame 0 should be a keyframe");
                let (frame1, _) = enc.encode_d3d11(33_333, false).expect("encode frame 1");
                assert!(!frame1.is_empty(), "frame 1 should emit Annex-B bytes");
            }
            Err(err) => {
                eprintln!("WmfHardwareEncoder skipped on this adapter: {err}");
            }
        }
    }
}

/// Largest encoded keyframe [`decode_h264_keyframe`] takes. A device-card
/// picture is a few tens of KiB; this only stops a confused peer from
/// handing the decoder megabytes.
pub const MAX_KEYFRAME_BYTES: usize = 1024 * 1024;

/// Largest picture side [`decode_h264_keyframe`] returns.
pub const MAX_DECODED_SIDE: u32 = 4096;

/// One decoded picture in NV12: a `stride`-wide luma plane of `plane_rows`
/// rows, then the interleaved chroma plane at `stride * plane_rows`. Only the
/// top-left `width` x `height` is the picture; the rest is decoder padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedNv12 {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub plane_rows: u32,
    pub data: Vec<u8>,
}

/// Decodes one H.264 keyframe (Annex-B with its SPS and PPS) into NV12 with
/// Windows' own software decoder (`CLSID_MSH264DecoderMFT`).
///
/// For device-card pictures: one call, one picture, nothing kept. Uses the
/// decoder that ships with Windows, so no codec is bundled.
///
/// # Errors
///
/// An empty or oversized keyframe, Media Foundation not starting, or the
/// decoder giving no picture for it.
pub fn decode_h264_keyframe(annexb: &[u8]) -> Result<DecodedNv12, Box<dyn Error>> {
    if annexb.is_empty() || annexb.len() > MAX_KEYFRAME_BYTES {
        return Err(format!("keyframe of {} bytes is not accepted", annexb.len()).into());
    }
    let len = u32::try_from(annexb.len())?;
    // SAFETY: COM and Media Foundation are started and stopped in pairs on this
    // thread; every COM object below lives inside this call, and every
    // out-pointer points at a local.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = match MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) {
            Ok(()) => {
                let result = decode_h264_keyframe_started(annexb, len);
                let _ = MFShutdown();
                result
            }
            Err(error) => Err(error.into()),
        };
        if com.is_ok() {
            CoUninitialize();
        }
        result
    }
}

/// [`decode_h264_keyframe`] once COM and Media Foundation are up.
///
/// # Safety
///
/// COM and Media Foundation must be started on this thread.
unsafe fn decode_h264_keyframe_started(
    annexb: &[u8],
    len: u32,
) -> Result<DecodedNv12, Box<dyn Error>> {
    // SAFETY: the caller started COM and Media Foundation; all objects are
    // local and every pointer below points at a local or a locked buffer.
    unsafe {
        let transform: IMFTransform =
            CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)?;
        let input_type = MFCreateMediaType()?;
        input_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        input_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        transform.SetInputType(0, &input_type, 0)?;
        set_nv12_output(&transform)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

        let input: IMFMediaBuffer = MFCreateMemoryBuffer(len)?;
        let mut ptr = std::ptr::null_mut();
        input.Lock(&raw mut ptr, None, None)?;
        if ptr.is_null() {
            let _ = input.Unlock();
            return Err("could not lock the decoder's input buffer".into());
        }
        std::ptr::copy_nonoverlapping(annexb.as_ptr(), ptr, annexb.len());
        input.Unlock()?;
        input.SetCurrentLength(len)?;
        let sample: IMFSample = MFCreateSample()?;
        sample.AddBuffer(&input)?;
        sample.SetSampleTime(0)?;
        sample.SetSampleDuration(333_333)?;
        let _ = sample.SetUINT32(&MF_SAMPLE_EXTENSION_CLEAN_POINT, 1);
        transform.ProcessInput(0, &sample, 0)?;
        // One picture and nothing after it: ask for everything now.
        transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
        transform.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;

        // A format change comes first on the first picture; a few rounds
        // cover it without looping on a decoder that misbehaves.
        for _ in 0..4 {
            let info = transform.GetOutputStreamInfo(0)?;
            let provides = (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            let ours = if provides {
                None
            } else {
                let size = info.cbSize.max(1);
                let buffer: IMFMediaBuffer = MFCreateMemoryBuffer(size)?;
                let out: IMFSample = MFCreateSample()?;
                out.AddBuffer(&buffer)?;
                Some(out)
            };
            let mut output = MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(ours),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            };
            let mut status = 0u32;
            let result =
                transform.ProcessOutput(0, std::slice::from_mut(&mut output), &raw mut status);
            let produced = ManuallyDrop::take(&mut output.pSample);
            let _ = ManuallyDrop::take(&mut output.pEvents);
            match result {
                Ok(()) => {
                    let produced = produced.ok_or("the decoder returned no picture")?;
                    return read_nv12(&transform, &produced);
                }
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    set_nv12_output(&transform)?;
                }
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Err("the decoder gave no picture for this keyframe".into());
                }
                Err(error) => return Err(error.into()),
            }
        }
        Err("the decoder kept changing format".into())
    }
}

/// Picks the decoder's NV12 output type.
///
/// # Safety
///
/// `transform` must be a live decoder MFT with its input type set.
unsafe fn set_nv12_output(transform: &IMFTransform) -> Result<(), Box<dyn Error>> {
    // SAFETY: `transform` is live per this function's contract.
    unsafe {
        for index in 0..32 {
            let Ok(candidate) = transform.GetOutputAvailableType(0, index) else {
                break;
            };
            if candidate.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_NV12 {
                transform.SetOutputType(0, &candidate, 0)?;
                return Ok(());
            }
        }
    }
    Err("the H.264 decoder offers no NV12 output".into())
}

/// Copies one decoded NV12 picture out of `sample`.
///
/// # Safety
///
/// `transform` must be the decoder that produced `sample`.
unsafe fn read_nv12(
    transform: &IMFTransform,
    sample: &IMFSample,
) -> Result<DecodedNv12, Box<dyn Error>> {
    // SAFETY: both objects are live per this function's contract; the buffer
    // is read only between Lock and Unlock, within the length Lock reports.
    unsafe {
        let current = transform.GetOutputCurrentType(0)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let width = (size >> 32) as u32;
        let height = (size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 || width > MAX_DECODED_SIDE || height > MAX_DECODED_SIDE {
            return Err(format!("decoded picture of {width}x{height} is not accepted").into());
        }
        let stride = current
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .ok()
            .filter(|stride| *stride >= width && *stride <= MAX_DECODED_SIDE * 2)
            .unwrap_or(width);
        let buffer = sample.ConvertToContiguousBuffer()?;
        let mut ptr = std::ptr::null_mut();
        let mut len = 0u32;
        buffer.Lock(&raw mut ptr, None, Some(&raw mut len))?;
        let data = if ptr.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(ptr, len as usize).to_vec()
        };
        buffer.Unlock()?;
        let plane_rows = nv12_plane_rows(data.len(), stride);
        if plane_rows < height {
            return Err(format!(
                "decoded buffer of {} bytes is too small for {width}x{height}",
                data.len()
            )
            .into());
        }
        Ok(DecodedNv12 {
            width,
            height,
            stride,
            plane_rows,
            data,
        })
    }
}

/// How many luma rows an NV12 buffer of `len` bytes holds at `stride`: the
/// luma plane is `stride * rows` bytes and the chroma plane half that.
#[must_use]
pub fn nv12_plane_rows(len: usize, stride: u32) -> u32 {
    let stride = stride as usize;
    if stride == 0 {
        return 0;
    }
    let rows = len / stride * 2 / 3;
    u32::try_from(rows & !1).unwrap_or(0)
}
