use crate::error::CaptureError;
use nvenc::session::Session;
use nvenc::sys::enums::NVencParamsRcMode;
use nvenc::sys::enums::NVencTuningInfo;
use nvenc::sys::guids::NV_ENC_CODEC_AV1_GUID;
use nvenc::sys::guids::NV_ENC_CODEC_H264_GUID;
use nvenc::sys::guids::NV_ENC_CODEC_HEVC_GUID;
use nvenc::sys::guids::NV_ENC_PRESET_P3_GUID;
use nvenc::sys::guids::NV_ENC_PRESET_P6_GUID;
use nvenc::sys::structs::Guid;
use nvenc::sys::structs::NVencRcParams;
use orchardpane_transport::codec::Codec;
use orchardpane_transport::codec::CodecSet;
use orchardpane_transport::codec::{WIRE_AV1, WIRE_HEVC};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_BGRA_SUPPORT;
use windows::Win32::Graphics::Direct3D11::D3D11_SDK_VERSION;
use windows::Win32::Graphics::Direct3D11::D3D11CreateDevice;
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
/// Frame budgets the NVENC VBV may hold. Without an explicit VBV, NVENC's
/// default buffer let the first frames after an encoder (re)start reach
/// 180-300 KB at 720p and 5-7 Mbps, about ten frame budgets. That burst
/// overflowed the iOS client's receive queues; the reported loss made ABR
/// restart NVENC again, which sent another burst. Two frame budgets keep an
/// IDR to about 70 paced datagrams while still giving it more than a P frame.
const VBV_FRAMES: u32 = 2;

/// VBV size in bits for a CBR stream.
pub(super) fn vbv_buffer_bits(bitrate_bps: u32, fps: u32) -> u32 {
    (bitrate_bps / fps.max(1)).saturating_mul(VBV_FRAMES).max(1)
}

// nvenc 0.1.0 keeps `vbv_buffer_size` and `vbv_initial_delay` private. They
// are written by position in the `#[repr(C)]` NV_ENC_RC_PARAMS layout:
// version, rateControlMode (C enum), constQP (3 x u32), averageBitRate,
// maxBitRate, vbvBufferSize, vbvInitialDelay, bit_fields. These checks pin that
// layout at compile time against the public fields on either side.
pub(super) const RC_AVERAGE_BIT_RATE_INDEX: usize = 5;
pub(super) const RC_MAX_BIT_RATE_INDEX: usize = 6;
pub(super) const RC_VBV_BUFFER_SIZE_INDEX: usize = 7;
pub(super) const RC_VBV_INITIAL_DELAY_INDEX: usize = 8;
pub(super) const RC_BIT_FIELDS_INDEX: usize = 9;
pub(super) const RC_ENABLE_LOOKAHEAD_BIT: u32 = 1 << 5;
pub(super) const RC_ZERO_REORDER_DELAY_BIT: u32 = 1 << 9;

const _: () =
    assert!(std::mem::offset_of!(NVencRcParams, average_bit_rate) == RC_AVERAGE_BIT_RATE_INDEX * 4);
const _: () = assert!(std::mem::offset_of!(NVencRcParams, look_ahead_depth) == 90);
const _: () = assert!(RC_BIT_FIELDS_INDEX * 4 == 36);
const _: () =
    assert!(RC_BIT_FIELDS_INDEX * 4 < std::mem::offset_of!(NVencRcParams, look_ahead_depth));

/// Preset and tuning for the two encoder profiles.
pub(super) fn encoder_profile(quality: bool) -> (Guid, NVencTuningInfo) {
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
pub(super) fn configure_rate_control(
    rc: &mut NVencRcParams,
    bitrate_bps: u32,
    fps: u32,
    quality: bool,
) {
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
pub(super) fn nvenc_codec_guid(codec: u8) -> Guid {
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

pub(super) fn wgc_nvenc_error(error: nvenc::sys::result::NVencError) -> CaptureError {
    format!("NVENC: {error:?}").into()
}

/// Translates the result of `encode_picture` into whether a packet is ready.
///
/// `NVencError::NeedMoreInput` indicates the encoder has buffered the input
/// frame but has not yet emitted a packet (e.g. look-ahead or reordering).
/// This is a non-fatal condition: no packet is available from the bitstream
/// buffer yet, but the session remains healthy and must not be torn down.
pub(super) fn handle_nvenc_picture_result(
    result: Result<(), nvenc::sys::result::NVencError>,
) -> Result<bool, CaptureError> {
    match result {
        Ok(()) => Ok(true),
        Err(nvenc::sys::result::NVencError::NeedMoreInput) => Ok(false),
        Err(error) => Err(format!("NVENC: {error:?}").into()),
    }
}

pub(super) fn nvenc_error(error: nvenc::sys::result::NVencError) -> CaptureError {
    format!("NVENC: {error:?}").into()
}
