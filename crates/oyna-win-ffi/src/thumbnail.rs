//! Live pictures for the device cards (`CONTROL_THUMBNAIL`).
//!
//! The shell asks for one still picture of one of the person's own devices
//! about every half minute while the device list is on screen. The viewer
//! fetches an encoded keyframe over a small device-authenticated, encrypted
//! pre-connect ([`oyna_viewer::ViewerRuntime::fetch_thumbnail`]); on Windows
//! the keyframe is decoded with the system's own H.264 decoder and handed to
//! the shell as BGRA. Hosts only answer the person's own devices (the
//! permission table plus admission's Saved-device rule), so a device that is
//! someone else's never gets a picture this way.

use std::sync::Arc;

use oyna_transport::codec::Codec;
use oyna_viewer::{Auth, CodecRequest, ViewerRuntime};

use crate::identity::OynaIdentity;
use crate::session::{OynaConnectRequest, parse_request, runtime};
use crate::strings::fail_message;
use crate::{OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_CONNECTED, OYNA_OK};

/// Largest picture side handed to the shell. The viewer asks for 480x270.
pub const OYNA_THUMBNAIL_MAX_SIDE: u32 = 1920;

/// Converts the top-left `width` x `height` of an NV12 picture to BGRA
/// (BT.601, limited range, as the Windows host encodes), writing
/// `width * height * 4` bytes into `out`.
///
/// `stride` is the luma row length in bytes and `plane_rows` how many luma
/// rows precede the chroma plane. Returns `false`, writing nothing, when the
/// source or `out` is too small for the picture.
#[must_use]
pub fn nv12_to_bgra(
    nv12: &[u8],
    stride: usize,
    plane_rows: usize,
    width: usize,
    height: usize,
    out: &mut [u8],
) -> bool {
    let Some(chroma_at) = stride.checked_mul(plane_rows) else {
        return false;
    };
    let chroma_len = stride.saturating_mul(height.div_ceil(2));
    let Some(pixels) = width.checked_mul(height) else {
        return false;
    };
    if width == 0
        || height == 0
        || stride < width.next_multiple_of(2)
        || plane_rows < height
        || nv12.len() < chroma_at.saturating_add(chroma_len)
        || out.len() < pixels.saturating_mul(4)
    {
        return false;
    }
    for y in 0..height {
        let luma_row = y * stride;
        let chroma_row = chroma_at + (y / 2) * stride;
        for x in 0..width {
            let luma = i32::from(nv12[luma_row + x]) - 16;
            let pair = chroma_row + (x & !1);
            let blue_diff = i32::from(nv12[pair]) - 128;
            let red_diff = i32::from(nv12[pair + 1]) - 128;
            let scaled = 298 * luma.max(0);
            let red = (scaled + 409 * red_diff + 128) >> 8;
            let green = (scaled - 100 * blue_diff - 208 * red_diff + 128) >> 8;
            let blue = (scaled + 516 * blue_diff + 128) >> 8;
            let at = (y * width + x) * 4;
            out[at] = clamp_byte(blue);
            out[at + 1] = clamp_byte(green);
            out[at + 2] = clamp_byte(red);
            out[at + 3] = 0xFF;
        }
    }
    true
}

fn clamp_byte(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or(u8::MAX)
}

/// One decoded device-card picture.
struct Picture {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Fetch one still picture of a paired device's screen, as BGRA.
///
/// Blocks for up to a few seconds: call it off the UI thread. The request must
/// use `OYNA_AUTH_DEVICE` with an open identity; `codec`, `codec_mask`, size,
/// rate and transport are replaced with what a card picture needs (H.264,
/// which every Windows PC decodes, at 480x270 over TCP).
///
/// On success writes the picture's size to `out_width` and `out_height` and
/// `width * height * 4` bytes of BGRA (top-down rows, opaque alpha) to
/// `out_bgra`. When `capacity` is too small, writes the size, nothing else,
/// and returns `OYNA_ERROR_INVALID_ARGUMENT`. Returns
/// `OYNA_ERROR_NOT_CONNECTED` when the device sent no picture (offline,
/// asleep, an older version, or not one of your own devices) and
/// `OYNA_ERROR_NOT_AVAILABLE` off Windows.
///
/// # Safety
///
/// `request` must point to a readable [`OynaConnectRequest`] whose strings are
/// NUL-terminated for the call; `identity` must be a live handle from
/// [`crate::oyna_identity_open`]. `out_bgra` must be writable for `capacity`
/// bytes; `out_width` and `out_height` must be writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_thumbnail_fetch(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
    out_bgra: *mut u8,
    capacity: usize,
    out_width: *mut u32,
    out_height: *mut u32,
) -> i32 {
    if out_bgra.is_null() || out_width.is_null() || out_height.is_null() || identity.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_thumbnail_fetch: identity and every out pointer are required",
        );
    }
    // SAFETY: both pointers follow this function's contract.
    let parsed = match unsafe { parse_request(request, identity) } {
        Ok(parsed) => parsed,
        Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
    };
    if parsed.request.auth != Auth::Device {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "card pictures are only fetched from paired devices",
        );
    }
    let Some(device) = parsed.identity else {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "an open identity is required");
    };
    let mut connect = parsed.request;
    connect.codec = CodecRequest::Single(Codec::H264);
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(message) => {
            return fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not create the runtime: {message}"),
            );
        }
    };
    let viewer = ViewerRuntime::with_device(Arc::clone(&device));
    let thumbnail = match runtime.block_on(viewer.fetch_thumbnail(&connect)) {
        Ok(thumbnail) => thumbnail,
        Err(error) => {
            tracing::debug!(%error, "no card picture");
            return fail_message(OYNA_ERROR_NOT_CONNECTED, &error.to_string());
        }
    };
    if thumbnail.codec != Codec::H264 {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the device answered with a codec other than H.264",
        );
    }
    let picture = match decode(&thumbnail.keyframe, thumbnail.width, thumbnail.height) {
        Ok(picture) => picture,
        Err(code) => return code,
    };
    // SAFETY: both out pointers are writable per this function's contract.
    unsafe {
        *out_width = picture.width;
        *out_height = picture.height;
    }
    if capacity < picture.bgra.len() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_thumbnail_fetch: the buffer is too small for the picture",
        );
    }
    // SAFETY: `out_bgra` is writable for `capacity` bytes, which is at least
    // the picture's length, and does not overlap the local vector.
    unsafe {
        std::ptr::copy_nonoverlapping(picture.bgra.as_ptr(), out_bgra, picture.bgra.len());
    }
    OYNA_OK
}

/// Decodes the keyframe and crops it to the size the host announced (the
/// decoder pads to whole macroblocks).
#[cfg(windows)]
fn decode(keyframe: &[u8], announced_width: u16, announced_height: u16) -> Result<Picture, i32> {
    let decoded = oyna_windows_host::wmf::decode_h264_keyframe(keyframe).map_err(|error| {
        fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            &format!("could not decode the card picture: {error}"),
        )
    })?;
    let mut width = decoded.width.min(OYNA_THUMBNAIL_MAX_SIDE);
    let mut height = decoded.height.min(OYNA_THUMBNAIL_MAX_SIDE);
    if announced_width > 0 {
        width = width.min(u32::from(announced_width));
    }
    if announced_height > 0 {
        height = height.min(u32::from(announced_height));
    }
    let mut bgra = vec![0u8; width as usize * height as usize * 4];
    if !nv12_to_bgra(
        &decoded.data,
        decoded.stride as usize,
        decoded.plane_rows as usize,
        width as usize,
        height as usize,
        &mut bgra,
    ) {
        return Err(fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the decoded card picture was smaller than announced",
        ));
    }
    Ok(Picture {
        width,
        height,
        bgra,
    })
}

#[cfg(not(windows))]
fn decode(_keyframe: &[u8], _width: u16, _height: u16) -> Result<Picture, i32> {
    Err(fail_message(
        crate::OYNA_ERROR_NOT_AVAILABLE,
        "card pictures are decoded with Windows' own H.264 decoder",
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A `width` x `height` NV12 picture of one colour, with padding.
    fn solid(y: u8, u: u8, v: u8, stride: usize, rows: usize) -> Vec<u8> {
        let mut data = vec![y; stride * rows];
        for _ in 0..(stride * rows / 2) / 2 {
            data.push(u);
            data.push(v);
        }
        data
    }

    #[test]
    fn black_white_and_red_come_out_right() {
        let mut out = vec![0u8; 4 * 2 * 4];
        assert!(nv12_to_bgra(
            &solid(16, 128, 128, 4, 2),
            4,
            2,
            4,
            2,
            &mut out
        ));
        assert_eq!(&out[..4], &[0, 0, 0, 255]);
        assert!(nv12_to_bgra(
            &solid(235, 128, 128, 4, 2),
            4,
            2,
            4,
            2,
            &mut out
        ));
        assert_eq!(&out[..4], &[255, 255, 255, 255]);
        // BT.601 red: Y 82, U 90, V 240.
        assert!(nv12_to_bgra(
            &solid(82, 90, 240, 4, 2),
            4,
            2,
            4,
            2,
            &mut out
        ));
        let [b, g, r, a] = [out[0], out[1], out[2], out[3]];
        assert!(r > 250 && g < 5 && b < 5 && a == 255, "{r} {g} {b}");
    }

    #[test]
    fn padding_is_cropped_away() {
        // A 6x4 picture in a decoder buffer 8 wide and 6 rows tall.
        let mut data = solid(235, 128, 128, 8, 6);
        // Make the padding column and rows black so leaking them would show.
        for row in 0..6 {
            data[row * 8 + 6] = 16;
            data[row * 8 + 7] = 16;
        }
        for byte in &mut data[4 * 8..6 * 8] {
            *byte = 16;
        }
        let mut out = vec![0u8; 6 * 4 * 4];
        assert!(nv12_to_bgra(&data, 8, 6, 6, 4, &mut out));
        assert!(out.chunks(4).all(|px| px == [255, 255, 255, 255]));
    }

    #[test]
    fn short_buffers_are_refused() {
        let data = solid(16, 128, 128, 4, 2);
        let mut out = vec![0u8; 4 * 2 * 4];
        assert!(!nv12_to_bgra(&data[..10], 4, 2, 4, 2, &mut out));
        assert!(!nv12_to_bgra(&data, 4, 2, 4, 2, &mut out[..8]));
        assert!(
            !nv12_to_bgra(&data, 2, 2, 4, 2, &mut out),
            "stride narrower than the picture"
        );
        assert!(
            !nv12_to_bgra(&data, 4, 1, 4, 2, &mut out),
            "fewer rows than the picture"
        );
        assert!(!nv12_to_bgra(&data, 4, 2, 0, 2, &mut out));
        assert!(!nv12_to_bgra(&data, usize::MAX, usize::MAX, 4, 2, &mut out));
    }

    #[test]
    fn odd_sizes_read_the_last_chroma_pair() {
        // 3x3 inside a 4-wide, 4-row buffer.
        let data = solid(235, 128, 128, 4, 4);
        let mut out = vec![0u8; 3 * 3 * 4];
        assert!(nv12_to_bgra(&data, 4, 4, 3, 3, &mut out));
        assert!(out.chunks(4).all(|px| px == [255, 255, 255, 255]));
    }

    #[test]
    fn missing_pointers_are_refused_before_any_network() {
        let mut width = 0u32;
        let mut height = 0u32;
        let mut pixels = [0u8; 16];
        // SAFETY: every pointer is either null or a live local.
        let code = unsafe {
            oyna_thumbnail_fetch(
                std::ptr::null(),
                std::ptr::null(),
                pixels.as_mut_ptr(),
                pixels.len(),
                &raw mut width,
                &raw mut height,
            )
        };
        assert_eq!(code, OYNA_ERROR_INVALID_ARGUMENT);
        assert_eq!((width, height), (0, 0));
    }
}
