//! Windows Media Foundation (WMF) H.264 hardware/software encoder fallback.
//!
//! Provides H.264 Annex-B encoding for non-Nvidia GPUs (AMD Radeon, Intel Arc / Iris / UHD,
//! Qualcomm Snapdragon, and Microsoft software CPU fallback).

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]
#![expect(
    clippy::cast_sign_loss,
    reason = "the Win32 field is a bit pattern, not a signed quantity"
)]
#![expect(
    clippy::cast_possible_wrap,
    reason = "the Win32 field is a bit pattern, not a signed quantity"
)]

use std::mem::ManuallyDrop;

use crate::error::EncodeError;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264EncoderMFT, IMFMediaBuffer, IMFSample, IMFTransform, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_VERSION, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video,
    MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_INFO,
    MFVideoFormat_H264, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::GUID;

/// GUID: MFSampleExtension_CleanPoint {9CDF01D8-A0F0-4341-895B-B41C7D32D67F}
const MF_SAMPLE_EXTENSION_CLEAN_POINT: GUID =
    GUID::from_u128(0x9cdf01d8_a0f0_4341_895b_b41c7d32d67f);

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

/// Releases the `MFT_OUTPUT_DATA_BUFFER` fields on every path out of
/// `encode`, including `?` returns. The fields are `ManuallyDrop` because
/// `ProcessOutput` may replace them; without dropping them here, the output
/// `IMFSample` (and the NV12 buffer it owns) leaked per frame (RUST-06).
struct OutputDataBufferGuard(MFT_OUTPUT_DATA_BUFFER);

impl Drop for OutputDataBufferGuard {
    fn drop(&mut self) {
        // SAFETY: both fields were wrapped in `ManuallyDrop::new` when the
        // buffer was built and this is the only place they are dropped.
        unsafe {
            ManuallyDrop::drop(&mut self.0.pSample);
            ManuallyDrop::drop(&mut self.0.pEvents);
        }
    }
}

/// Windows Media Foundation H.264 Encoder.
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
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, EncodeError> {
        let width = width.max(2) & !1;
        let height = height.max(2) & !1;
        let fps = fps.max(1);
        let bitrate_bps = bitrate_bps.max(100_000);

        // SAFETY: Instantiates MFT and configures standard input/output media types.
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
    ) -> Result<(Vec<u8>, bool), EncodeError> {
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

            let mut output_data_buffer = OutputDataBufferGuard(MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(Some(out_sample.clone())),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            });

            let mut status = 0u32;
            let mut encoded_bytes = Vec::new();
            let mut is_keyframe = false;

            let process_res = self.transform.ProcessOutput(
                0,
                std::slice::from_mut(&mut output_data_buffer.0),
                &raw mut status,
            );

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
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

impl Drop for WmfH264Encoder {
    fn drop(&mut self) {
        // SAFETY: Notifies end of stream and shuts down Media Foundation.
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
        let width = 64;
        let height = 64;
        let bgra = vec![128u8; width * height * 4];
        let mut nv12 = vec![0u8; width * height * 3 / 2];
        convert_bgra_to_nv12(&bgra, &mut nv12, width, height);

        // Check that luma values are populated
        assert!(nv12[0] > 0);
        assert!(nv12[width * height] > 0);
    }

    #[test]
    fn test_wmf_encoder_init_and_encode() {
        let mut encoder = match WmfH264Encoder::new(320, 240, 30, 2_000_000) {
            Ok(enc) => enc,
            Err(e) => {
                eprintln!("WMF encoder creation skipped or failed in test env: {e}");
                return;
            }
        };

        let dummy_bgra = vec![200u8; 320 * 240 * 4];
        let res = encoder.encode(&dummy_bgra, 0, true);
        assert!(res.is_ok(), "WMF encode should succeed");
    }

    /// RUST-06: 10,000 synthetic frames must not grow the process. Before the
    /// `MFT_OUTPUT_DATA_BUFFER` guard this leaked one `IMFSample` (plus its
    /// NV12 buffer, ~115 KB at this size) per frame, about 1.2 GB over the run.
    /// Run with: cargo test -p orchardpane-windows-host -- --ignored
    #[test]
    #[ignore = "long-running leak check (encodes 10k frames)"]
    fn wmf_encode_10k_frames_private_bytes_stay_flat() {
        use windows::Win32::System::ProcessStatus::{
            GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };

        fn private_bytes() -> u64 {
            // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and
            // `PROCESS_MEMORY_COUNTERS_EX` is initialized with its own size,
            // as `GetProcessMemoryInfo` requires.
            unsafe {
                let mut counters = PROCESS_MEMORY_COUNTERS_EX {
                    cb: u32::try_from(std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>())
                        .unwrap_or_default(),
                    ..Default::default()
                };
                let result = GetProcessMemoryInfo(
                    windows::Win32::System::Threading::GetCurrentProcess(),
                    // SAFETY: `PROCESS_MEMORY_COUNTERS_EX` is
                    // `PROCESS_MEMORY_COUNTERS` plus the trailing
                    // `PrivateUsage` field, which is exactly what this check
                    // reads; the API accepts the EX struct via this cast.
                    std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                    counters.cb,
                );
                assert!(result.is_ok(), "GetProcessMemoryInfo failed");
                u64::try_from(counters.PrivateUsage).unwrap_or(u64::MAX)
            }
        }

        let mut encoder = match WmfH264Encoder::new(320, 240, 30, 2_000_000) {
            Ok(enc) => enc,
            Err(e) => {
                eprintln!("WMF encoder creation skipped or failed in test env: {e}");
                return;
            }
        };
        let dummy_bgra = vec![200u8; 320 * 240 * 4];

        // Warm up (MFT allocates lazily on the first frames).
        for i in 0..50u64 {
            encoder
                .encode(&dummy_bgra, i * 33_333, i % 30 == 0)
                .expect("warmup encode");
        }
        let before = private_bytes();

        for i in 50..10_050u64 {
            encoder
                .encode(&dummy_bgra, i * 33_333, i % 30 == 0)
                .expect("encode");
        }
        let after = private_bytes();

        let growth_mib = after.saturating_sub(before) / (1024 * 1024);
        assert!(
            growth_mib < 32,
            "private bytes grew {growth_mib} MiB over 10k frames; output samples are leaking"
        );
    }
}
