use super::CaptureFlags;
use super::FrameStages;
use super::clock::host_monotonic_us;
use super::converter::MappedTexture;
use super::converter::create_converter;
use super::micros_u32;
use super::nvenc_config::configure_rate_control;
use super::nvenc_config::encoder_profile;
use super::nvenc_config::handle_nvenc_picture_result;
use super::nvenc_config::nvenc_codec_guid;
use super::nvenc_config::nvenc_error;
use super::pipeline::ActiveEncoder;
use super::pipeline::EncoderState;
use super::session_epoch;
use crate::error::CaptureError;
use nvenc::session::InitParams;
use nvenc::session::Session;
use nvenc::sys::enums::NVencBufferFormat;
use nvenc::sys::enums::NVencPicStruct;
use nvenc::sys::enums::NVencPicType;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_MAP_READ;
use windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE;
use windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC;
use windows::Win32::Graphics::Direct3D11::D3D11_USAGE_STAGING;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
pub(super) fn encode_and_send(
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
pub(super) fn initialize_encoder(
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
