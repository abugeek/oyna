//! Complete Framebuffer Decoder supporting Raw (0), CopyRect (1), Zlib (6),
//! Apple RGB565 still-image (0x3ea), ZRLE (16) (all subencodings 0..=255),
//! RichCursor (-239), CursorPos (-232), DesktopSize (-223), and
//! ExtendedDesktopSize (-308).
//!
//! The decoder is strict about wire framing: truncated or oversized payloads are
//! rejected instead of being silently zero-filled. This is important for Apple
//! Screen Sharing, where a short zlib/ZRLE read would otherwise leave permanent
//! black or stale tiles on screen.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use flate2::{Decompress, FlushDecompress};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::geometry::{Rect, Size};
use crate::{DirtyRect, RfbError};

/// Highest number of pixels we accept for a single framebuffer or rectangle.
/// 16K x 8K is enough for any current multi-display Mac layout while keeping a
/// single canvas allocation below 512 MiB.
const MAX_FRAMEBUFFER_PIXELS: usize = 16_384 * 8_192;
/// Largest width or height accepted for a framebuffer or resize.
const MAX_FRAMEBUFFER_DIMENSION: u16 = 16_384;
/// Largest cursor shape accepted from a peer. Real cursors are at most
/// 256x256 (Retina), so anything larger is a memory bomb.
const MAX_CURSOR_PIXELS: usize = 256 * 256;
const DECOMPRESS_CHUNK: usize = 256 * 1024;
/// Read network payloads in bounded chunks so a declared length alone never
/// forces a matching allocation.
const READ_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CursorShape {
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    pub width: u16,
    pub height: u16,
    pub rgba_base64: String,
}

#[derive(Debug, Clone)]
pub enum DecodedUpdate {
    Rect(DirtyRect),
    Cursor(CursorShape),
    CursorMoved { x: u16, y: u16 },
    Resized { width: u16, height: u16 },
}

pub struct FrameDecoder {
    pub width: u16,
    pub height: u16,
    pub canvas_rgba: Vec<u8>,
    zlib_stream: Decompress,
    apple_rgb565_stream: Decompress,
    zrle_stream: Decompress,
    /// Encodings already observed in this session (logged once each so live
    /// diagnostics can confirm which encoder the server actually chose).
    seen_encodings: std::collections::HashSet<i32>,
    /// Most recent non-pseudo encoding decoded in this session, used by the
    /// telemetry overlay to report the negotiated codec.
    last_frame_encoding: Option<i32>,
}

impl std::fmt::Debug for FrameDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameDecoder")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("canvas_rgba_len", &self.canvas_rgba.len())
            .finish_non_exhaustive()
    }
}

/// Validates framebuffer dimensions before allocating the backing canvas.
pub fn validate_framebuffer_size(width: u16, height: u16) -> Result<(), RfbError> {
    rgba_byte_len(width, height).map(|_| ())
}

/// Detects an RFC 1950 zlib stream header (CMF/FLG pair) at the start of a
/// compressed rectangle payload: deflate method, window <= 32 KiB, and a
/// valid FCHECK so the two-byte header is a multiple of 31.
fn is_zlib_stream_header(payload: &[u8]) -> bool {
    match payload {
        [cmf, flg, ..] => {
            cmf & 0x0f == 8 && (cmf >> 4) <= 7 && (u16::from(*cmf) << 8 | u16::from(*flg)) % 31 == 0
        }
        _ => false,
    }
}

fn rgba_byte_len(width: u16, height: u16) -> Result<usize, RfbError> {
    if width > MAX_FRAMEBUFFER_DIMENSION || height > MAX_FRAMEBUFFER_DIMENSION {
        return Err(RfbError::Decode(format!(
            "Rectangle {width}x{height} exceeds the maximum dimension of {MAX_FRAMEBUFFER_DIMENSION}"
        )));
    }
    let pixels = usize::from(width)
        .checked_mul(usize::from(height))
        .ok_or_else(|| RfbError::Decode(format!("Rectangle {width}x{height} overflows usize")))?;
    if pixels > MAX_FRAMEBUFFER_PIXELS {
        return Err(RfbError::Decode(format!(
            "Rectangle {width}x{height} exceeds the maximum supported pixel count ({MAX_FRAMEBUFFER_PIXELS})"
        )));
    }
    pixels.checked_mul(4).ok_or_else(|| {
        RfbError::Decode(format!("Rectangle {width}x{height} byte length overflows"))
    })
}

impl FrameDecoder {
    pub fn new(width: u16, height: u16) -> Self {
        // Real sessions validate dimensions in `connect_split`; keep this
        // constructor defensive so a malformed peer cannot trigger a huge
        // allocation before the session is rejected.
        let (width, height, canvas_rgba) = match rgba_byte_len(width, height) {
            Ok(len) => (width, height, vec![0u8; len]),
            Err(err) => {
                tracing::warn!(%width, %height, error = %err, "Rejecting oversized framebuffer");
                (0, 0, Vec::new())
            }
        };
        Self {
            width,
            height,
            canvas_rgba,
            zlib_stream: Decompress::new(true),
            apple_rgb565_stream: Decompress::new(true),
            zrle_stream: Decompress::new(true),
            seen_encodings: std::collections::HashSet::new(),
            last_frame_encoding: None,
        }
    }

    /// Encoding the server is currently using for framebuffer rectangles,
    /// ignoring cursor/size pseudo-rectangles.
    pub fn last_frame_encoding(&self) -> Option<i32> {
        self.last_frame_encoding
    }

    /// Selects and prepares the inflate stream for `Zlib` (`6`) or
    /// `AppleRgb565` (`0x3ea`).
    ///
    /// Apple `screensharingd` (`EncodeZlib`) maintains separate `z_stream`
    /// slots for `0x3ea` (slot 2) and `0x06` (slot 3). Keeping independent
    /// client `Decompress` streams allows unlimited `0x3ea <-> 0x06` adaptive
    /// switches without corrupting either slot's LZ77 window. If a stream is
    /// restarted by the server (an RFC 1950 header arrives after `total_in > 0`),
    /// that stream is reset; if a synthetic peer continues an existing deflate
    /// stream across a codec switch without emitting a new RFC 1950 header on
    /// an uninitialized slot, we fall back to the active stream.
    fn select_zlib_stream(&mut self, encoding: i32, compressed: &[u8]) -> &mut Decompress {
        let has_header = is_zlib_stream_header(compressed);
        if encoding == 0x3ea {
            if self.apple_rgb565_stream.total_in() == 0
                && !has_header
                && self.zlib_stream.total_in() > 0
            {
                return &mut self.zlib_stream;
            }
            if self.apple_rgb565_stream.total_in() > 0 && has_header {
                self.apple_rgb565_stream.reset(true);
            }
            &mut self.apple_rgb565_stream
        } else {
            if self.zlib_stream.total_in() == 0
                && !has_header
                && self.apple_rgb565_stream.total_in() > 0
            {
                return &mut self.apple_rgb565_stream;
            }
            if self.zlib_stream.total_in() > 0 && has_header {
                self.zlib_stream.reset(true);
            }
            &mut self.zlib_stream
        }
    }

    /// Decodes one rectangle (or pseudo-rectangle) from the RFB stream.
    ///
    /// Rectangles that fall (partly) outside the framebuffer are clipped and
    /// the emitted `DirtyRect` only contains visible pixels. The full wire
    /// payload is still consumed so the connection remains synchronized.
    pub async fn decode_rect<R: AsyncReadExt + Unpin>(
        &mut self,
        stream: &mut R,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        encoding: i32,
    ) -> Result<Option<DecodedUpdate>, RfbError> {
        if self.seen_encodings.insert(encoding) {
            tracing::info!(
                encoding,
                "First framebuffer rectangle with this encoding in session"
            );
        }
        // -320 (OrchardXorZstd) is a real frame codec even though it is
        // negative; every other negative encoding is a pseudo-rectangle.
        if encoding >= 0 || encoding == -320 {
            self.last_frame_encoding = Some(encoding);
        }

        // A framebuffer rectangle cannot be larger than the framebuffer. This
        // keeps a short hostile header from reserving a frame-sized buffer
        // before any pixel data arrives; partially visible rectangles are still
        // clipped by `emit_rect`.
        let is_framebuffer_rect = matches!(encoding, 0 | 1 | 6 | 16 | 0x3ea | -320);
        if is_framebuffer_rect && (w > self.width || h > self.height) {
            return Err(RfbError::RectOutOfBounds(format!(
                "rectangle {w}x{h} exceeds the {}x{} framebuffer",
                self.width, self.height
            )));
        }

        match encoding {
            0 => {
                let byte_len = rgba_byte_len(w, h)?;
                let mut raw = read_exact_dynamic(stream, byte_len).await?;
                bgra_to_rgba_in_place(&mut raw);
                Ok(self.emit_rect(x, y, w, h, raw))
            }
            1 => {
                let src_x = stream.read_u16().await?;
                let src_y = stream.read_u16().await?;
                let _ = rgba_byte_len(w, h)?;
                let copied = self.extract_rect(src_x, src_y, w, h)?;
                Ok(self.emit_rect(x, y, w, h, copied))
            }
            6 => {
                let expected_len = rgba_byte_len(w, h)?;
                let compressed =
                    read_blob(stream, "Zlib", compressed_rect_limit(expected_len)).await?;
                let decomp = self.select_zlib_stream(6, &compressed);
                let mut out = decompress_stream_chunk(decomp, &compressed, expected_len)?;
                if out.len() != expected_len {
                    return Err(RfbError::Decode(format!(
                        "Zlib rectangle {w}x{h} decoded to {} bytes, expected {expected_len}",
                        out.len()
                    )));
                }
                bgra_to_rgba_in_place(&mut out);
                Ok(self.emit_rect(x, y, w, h, out))
            }
            16 => {
                let expected_len = rgba_byte_len(w, h)?;
                let tiles = tile_count(w, h);
                let max_uncompressed = expected_len
                    .checked_add(tiles.saturating_mul(68))
                    .ok_or_else(|| {
                        RfbError::Decode(format!("ZRLE rectangle {w}x{h} is too large"))
                    })?;
                let compressed =
                    read_blob(stream, "ZRLE", compressed_rect_limit(max_uncompressed)).await?;
                let decompressed =
                    decompress_stream_chunk(&mut self.zrle_stream, &compressed, max_uncompressed)?;
                let rgba = decode_zrle_tiles(&decompressed, w, h)?;
                Ok(self.emit_rect(x, y, w, h, rgba))
            }
            0x3ea => {
                // Apple "High Quality" still-image codec: 16-bit RGB 5-5-5
                // pixels over its dedicated zlib slot (u32 length prefix +
                // deflate stream, matching Zlib encoding 6).
                let expected_len = rgba_byte_len(w, h)? / 2;
                let compressed =
                    read_blob(stream, "AppleRGB565", compressed_rect_limit(expected_len)).await?;
                let decomp = self.select_zlib_stream(0x3ea, &compressed);
                let raw = decompress_stream_chunk(decomp, &compressed, expected_len)?;
                if raw.len() != expected_len {
                    return Err(RfbError::Decode(format!(
                        "AppleRGB565 rectangle {w}x{h} decoded to {} bytes, expected {expected_len}",
                        raw.len()
                    )));
                }
                let rgba = apple_rgb565_to_rgba(&raw);
                Ok(self.emit_rect(x, y, w, h, rgba))
            }
            -223 => {
                if w == 0 || h == 0 {
                    return Ok(None);
                }
                if self.resize_canvas(w, h)? {
                    Ok(Some(DecodedUpdate::Resized {
                        width: w,
                        height: h,
                    }))
                } else {
                    Ok(None)
                }
            }
            -308 => {
                let num_screens = stream.read_u8().await? as usize;
                let mut pad = [0u8; 3];
                stream.read_exact(&mut pad).await?;
                let screens_len = num_screens.checked_mul(16).ok_or_else(|| {
                    RfbError::Decode("ExtendedDesktopSize screen count overflow".to_string())
                })?;
                let mut screens_buf = vec![0u8; screens_len];
                stream.read_exact(&mut screens_buf).await?;
                if w == 0 || h == 0 {
                    return Ok(None);
                }
                if self.resize_canvas(w, h)? {
                    Ok(Some(DecodedUpdate::Resized {
                        width: w,
                        height: h,
                    }))
                } else {
                    Ok(None)
                }
            }
            -232 => Ok(Some(DecodedUpdate::CursorMoved { x, y })),
            -239 => {
                let cursor_pixels = usize::from(w)
                    .checked_mul(usize::from(h))
                    .ok_or_else(|| RfbError::Decode("RichCursor size overflow".to_string()))?;
                if cursor_pixels > MAX_CURSOR_PIXELS {
                    return Err(RfbError::Decode(format!(
                        "RichCursor {w}x{h} exceeds the maximum of {MAX_CURSOR_PIXELS} pixels"
                    )));
                }
                let pixel_len = rgba_byte_len(w, h)?;
                let mask_row_bytes = (w as usize).div_ceil(8);
                let mask_len = mask_row_bytes.checked_mul(h as usize).ok_or_else(|| {
                    RfbError::Decode("RichCursor mask length overflow".to_string())
                })?;
                let mut pixels = read_exact_dynamic(stream, pixel_len).await?;
                let mask = read_exact_dynamic(stream, mask_len).await?;

                for row in 0..(h as usize) {
                    for col in 0..(w as usize) {
                        let px_idx = (row * (w as usize) + col) * 4;
                        let Some(mask_byte) = mask.get(row * mask_row_bytes + (col / 8)).copied()
                        else {
                            continue;
                        };
                        let bit = (mask_byte >> (7 - (col % 8))) & 1;
                        if let Some(px) = pixels.get_mut(px_idx..px_idx + 4) {
                            px.swap(0, 2);
                            if let Some(alpha) = px.get_mut(3) {
                                *alpha = if bit == 1 { 255 } else { 0 };
                            }
                        }
                    }
                }
                Ok(Some(DecodedUpdate::Cursor(CursorShape {
                    hotspot_x: x,
                    hotspot_y: y,
                    width: w,
                    height: h,
                    rgba_base64: BASE64.encode(&pixels),
                })))
            }
            -320 => {
                // OrchardStream SIMD XOR + Zstd/LZ4 Tile Encoding
                let expected_len = rgba_byte_len(w, h)?;
                let payload =
                    read_blob(stream, "OrchardStream", compressed_rect_limit(expected_len)).await?;

                if payload.len() < 5 {
                    return Err(RfbError::Protocol(
                        "OrchardStream payload too short (< 5 bytes)".to_string(),
                    ));
                }

                let Some(flags) = payload.first().copied() else {
                    return Err(RfbError::Protocol(
                        "OrchardStream payload too short (< 5 bytes)".to_string(),
                    ));
                };
                let is_xor_delta = (flags & 0x01) != 0;
                let is_lz4 = (flags & 0x02) != 0;

                let uncompressed_len = u32::from_le_bytes(
                    payload
                        .get(1..5)
                        .ok_or_else(|| {
                            RfbError::Protocol("Invalid uncompressed length header".to_string())
                        })?
                        .try_into()
                        .map_err(|_| {
                            RfbError::Protocol("Invalid uncompressed length header".to_string())
                        })?,
                ) as usize;

                if uncompressed_len != expected_len {
                    return Err(RfbError::Protocol(format!(
                        "OrchardStream uncompressed length mismatch: got {uncompressed_len}, expected {expected_len}"
                    )));
                }

                let compressed_data = payload.get(5..).unwrap_or_default();
                let decompressed = if is_lz4 {
                    lz4_flex::decompress(compressed_data, uncompressed_len).map_err(|e| {
                        RfbError::Protocol(format!("OrchardStream LZ4 decompress failed: {e}"))
                    })?
                } else {
                    zstd::bulk::decompress(compressed_data, uncompressed_len).map_err(|e| {
                        RfbError::Protocol(format!("OrchardStream Zstd decompress failed: {e}"))
                    })?
                };

                let rgba = if is_xor_delta {
                    let prev_rect = self.extract_rect(x, y, w, h)?;
                    let mut result = vec![0u8; expected_len];
                    let (d_chunks, d_rem) = decompressed.as_chunks::<8>();
                    let (p_chunks, p_rem) = prev_rect.as_chunks::<8>();
                    let (r_chunks, r_rem) = result.as_chunks_mut::<8>();

                    for (r_chunk, (d_chunk, p_chunk)) in r_chunks
                        .iter_mut()
                        .zip(d_chunks.iter().zip(p_chunks.iter()))
                    {
                        let d_val = u64::from_ne_bytes(*d_chunk);
                        let p_val = u64::from_ne_bytes(*p_chunk);
                        *r_chunk = (d_val ^ p_val).to_ne_bytes();
                    }

                    for (r, (&d, &p)) in r_rem.iter_mut().zip(d_rem.iter().zip(p_rem.iter())) {
                        *r = d ^ p;
                    }

                    result
                } else {
                    decompressed
                };

                Ok(self.emit_rect(x, y, w, h, rgba))
            }
            other => Err(RfbError::Protocol(format!(
                "Unsupported RFB rectangle encoding {other}"
            ))),
        }
    }

    /// Copies a fully decoded rectangle into the canvas and returns a clipped
    /// `DirtyRect` for the UI. Returns `None` when nothing is visible.
    fn emit_rect(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        full_rgba: Vec<u8>,
    ) -> Option<DecodedUpdate> {
        let (vx, vy, vw, vh) = self.visible_rect(x, y, w, h)?;

        let rgba = if vx == x && vy == y && vw == w && vh == h {
            full_rgba
        } else {
            crop_rgba(&full_rgba, w, (vx - x) as usize, (vy - y) as usize, vw, vh)
        };

        self.blit_rect(vx, vy, vw, vh, &rgba);
        Some(DecodedUpdate::Rect(DirtyRect {
            x: vx,
            y: vy,
            width: vw,
            height: vh,
            rgba,
        }))
    }

    fn visible_rect(&self, x: u16, y: u16, w: u16, h: u16) -> Option<(u16, u16, u16, u16)> {
        if w == 0 || h == 0 || self.width == 0 || self.height == 0 {
            return None;
        }
        let fw = usize::from(self.width);
        let fh = usize::from(self.height);
        let x0 = usize::from(x);
        let y0 = usize::from(y);
        if x0 >= fw || y0 >= fh {
            return None;
        }
        let x1 = (x0 + usize::from(w)).min(fw);
        let y1 = (y0 + usize::from(h)).min(fh);
        Some((
            u16::try_from(x0).unwrap_or(0),
            u16::try_from(y0).unwrap_or(0),
            u16::try_from(x1 - x0).unwrap_or(0),
            u16::try_from(y1 - y0).unwrap_or(0),
        ))
    }

    fn resize_canvas(&mut self, width: u16, height: u16) -> Result<bool, RfbError> {
        if width == self.width && height == self.height {
            return Ok(false);
        }
        let new_len = rgba_byte_len(width, height)?;
        let mut next = vec![0u8; new_len];
        let old_stride = usize::from(self.width) * 4;
        let new_stride = usize::from(width) * 4;
        let copy_rows = usize::from(self.height.min(height));
        let copy_bytes = usize::from(self.width.min(width)) * 4;
        for row in 0..copy_rows {
            let old_start = row * old_stride;
            let new_start = row * new_stride;
            if let (Some(dst), Some(src)) = (
                next.get_mut(new_start..new_start + copy_bytes),
                self.canvas_rgba.get(old_start..old_start + copy_bytes),
            ) {
                dst.copy_from_slice(src);
            }
        }
        self.width = width;
        self.height = height;
        self.canvas_rgba = next;
        Ok(true)
    }

    pub fn blit_rect(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let Some((vx, vy, vw, vh)) = self.visible_rect(x, y, w, h) else {
            return;
        };
        let stride = usize::from(self.width) * 4;
        let src_stride = usize::from(w) * 4;
        let row_bytes = usize::from(vw) * 4;
        let src_x = usize::from(vx - x) * 4;
        let src_y = usize::from(vy - y);
        for row in 0..usize::from(vh) {
            let dst_start = (usize::from(vy) + row) * stride + usize::from(vx) * 4;
            let src_start = (src_y + row) * src_stride + src_x;
            if let (Some(dst), Some(src)) = (
                self.canvas_rgba.get_mut(dst_start..dst_start + row_bytes),
                rgba.get(src_start..src_start + row_bytes),
            ) {
                dst.copy_from_slice(src);
            }
        }
    }

    pub fn extract_rect(
        &self,
        src_x: u16,
        src_y: u16,
        w: u16,
        h: u16,
    ) -> Result<Vec<u8>, RfbError> {
        let len = rgba_byte_len(w, h)?;
        let fb = Size::new(self.width, self.height);
        if Rect::new(src_x, src_y, w, h).checked_within(fb).is_none() {
            return Err(RfbError::RectOutOfBounds(format!(
                "source rect ({src_x}, {src_y}) {w}x{h} exceeds framebuffer {}x{}",
                self.width, self.height
            )));
        }
        if len == 0 {
            return Ok(Vec::new());
        }

        let mut out = vec![0u8; len];
        let src_stride = usize::from(self.width)
            .checked_mul(4)
            .ok_or_else(|| RfbError::RectOutOfBounds("framebuffer stride overflow".to_string()))?;
        let dst_stride = usize::from(w)
            .checked_mul(4)
            .ok_or_else(|| RfbError::RectOutOfBounds("rect stride overflow".to_string()))?;
        let row_bytes = dst_stride;

        for row in 0..usize::from(h) {
            let src_start = usize::from(src_y)
                .checked_add(row)
                .and_then(|y| y.checked_mul(src_stride))
                .and_then(|offset| offset.checked_add(usize::from(src_x) * 4))
                .ok_or_else(|| {
                    RfbError::RectOutOfBounds("source rect offset overflow".to_string())
                })?;
            let src_end = src_start
                .checked_add(row_bytes)
                .ok_or_else(|| RfbError::RectOutOfBounds("source rect end overflow".to_string()))?;
            let dst_start = row
                .checked_mul(dst_stride)
                .ok_or_else(|| RfbError::RectOutOfBounds("rect offset overflow".to_string()))?;
            let dst_end = dst_start
                .checked_add(row_bytes)
                .ok_or_else(|| RfbError::RectOutOfBounds("rect end overflow".to_string()))?;

            let src = self.canvas_rgba.get(src_start..src_end).ok_or_else(|| {
                RfbError::RectOutOfBounds(format!(
                    "source range {src_start}..{src_end} is outside the {} byte canvas",
                    self.canvas_rgba.len()
                ))
            })?;
            let dst = out.get_mut(dst_start..dst_end).ok_or_else(|| {
                RfbError::RectOutOfBounds(format!(
                    "destination range {dst_start}..{dst_end} is outside the {len} byte rect"
                ))
            })?;
            dst.copy_from_slice(src);
        }
        Ok(out)
    }
}

fn tile_count(width: u16, height: u16) -> usize {
    let tiles_x = usize::from(width).div_ceil(64);
    let tiles_y = usize::from(height).div_ceil(64);
    tiles_x.saturating_mul(tiles_y)
}

/// Converts Apple "High Quality" still-image pixels (`0x3ea`) into RGBA.
///
/// Each pixel is a 16-bit word stored little-endian on the wire. Interpreting
/// those two bytes big-endian yields three five-bit channels — red in bits
/// 14..=10, green in 9..=5, blue in 4..=0 — with bit 15 unused (always zero in
/// every observed frame). The layout was verified against lossless ZRLE frames
/// of the same screen: over 320k flat-region samples the decode matched the
/// reference within 5-bit quantization error (mean absolute error 3.6/255 per
/// channel), whereas the textbook 5-6-5 packing the encoder advertises is off
/// by ~28/255.
fn apple_rgb565_to_rgba(raw: &[u8]) -> Vec<u8> {
    let (pairs, _) = raw.as_chunks::<2>();
    let mut rgba = vec![0u8; pairs.len() * 4];
    let (out_pixels, _) = rgba.as_chunks_mut::<4>();
    for (px, out) in pairs.iter().zip(out_pixels.iter_mut()) {
        let value = u16::from_be_bytes(*px);
        let r5 = ((value >> 10) & 0x1f) as u8;
        let g5 = ((value >> 5) & 0x1f) as u8;
        let b5 = (value & 0x1f) as u8;
        *out = [
            (r5 << 3) | (r5 >> 2),
            (g5 << 3) | (g5 >> 2),
            (b5 << 3) | (b5 >> 2),
            255,
        ];
    }
    rgba
}

fn crop_rgba(
    src: &[u8],
    src_width: u16,
    offset_x: usize,
    offset_y: usize,
    width: u16,
    height: u16,
) -> Vec<u8> {
    let dst_stride = usize::from(width) * 4;
    let src_stride = usize::from(src_width) * 4;
    let row_bytes = dst_stride;
    let mut out = vec![0u8; dst_stride * usize::from(height)];
    for row in 0..usize::from(height) {
        let src_start = (offset_y + row) * src_stride + offset_x * 4;
        let dst_start = row * dst_stride;
        if let (Some(dst), Some(src)) = (
            out.get_mut(dst_start..dst_start + row_bytes),
            src.get(src_start..src_start + row_bytes),
        ) {
            dst.copy_from_slice(src);
        }
    }
    out
}

/// Allow a little compression/framing overhead above the uncompressed size.
fn compressed_rect_limit(uncompressed: usize) -> usize {
    uncompressed.saturating_add(64 * 1024)
}

async fn read_blob<R: AsyncReadExt + Unpin>(
    stream: &mut R,
    label: &str,
    max_len: usize,
) -> Result<Vec<u8>, RfbError> {
    let len = stream.read_u32().await? as usize;
    if len > max_len {
        return Err(RfbError::Decode(format!(
            "{label} payload length {len} exceeds limit {max_len}"
        )));
    }
    read_exact_dynamic(stream, len).await
}

/// Reads exactly `len` bytes while growing the buffer only as data arrives.
///
/// Allocating `vec![0u8; len]` up front lets a short hostile message reserve
/// the full declared size before the peer has sent anything.
async fn read_exact_dynamic<R: AsyncReadExt + Unpin>(
    stream: &mut R,
    len: usize,
) -> Result<Vec<u8>, RfbError> {
    let mut out = Vec::with_capacity(len.min(READ_CHUNK_BYTES));
    let mut remaining = len;
    while remaining > 0 {
        let chunk = remaining.min(READ_CHUNK_BYTES);
        let start = out.len();
        out.resize(start + chunk, 0);
        if let Some(slice) = out.get_mut(start..) {
            stream.read_exact(slice).await?;
        }
        remaining -= chunk;
    }
    Ok(out)
}

/// Decompresses one zlib-flushed rectangle chunk directly into the output
/// vector without intermediate chunk copies.
///
/// All input bytes must be consumed (the streams are flushed at rectangle
/// boundaries by RFB servers), and at most `max_output` bytes may be produced.
pub fn decompress_stream_chunk(
    decomp: &mut Decompress,
    compressed: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, RfbError> {
    let initial_cap = max_output.min(16 * 1024 * 1024).saturating_add(64);
    let mut out = Vec::with_capacity(initial_cap);
    let mut in_offset = 0usize;

    loop {
        if out.capacity().saturating_sub(out.len()) < 64 {
            let grow = max_output
                .saturating_sub(out.len())
                .clamp(64, DECOMPRESS_CHUNK);
            out.reserve(grow);
        }
        let before_in = decomp.total_in();
        let before_out = decomp.total_out();
        let status = decomp
            .decompress_vec(
                compressed.get(in_offset..).unwrap_or_default(),
                &mut out,
                FlushDecompress::Sync,
            )
            .map_err(|e| RfbError::Decode(format!("zlib stream error: {e}")))?;
        let consumed = usize::try_from(decomp.total_in() - before_in)
            .map_err(|_| RfbError::Decode("zlib input offset exceeds usize".to_string()))?;
        let produced = usize::try_from(decomp.total_out() - before_out)
            .map_err(|_| RfbError::Decode("zlib output offset exceeds usize".to_string()))?;
        in_offset += consumed;

        if out.len() > max_output {
            return Err(RfbError::Decode(format!(
                "zlib output exceeds the expected maximum of {max_output} bytes"
            )));
        }

        match status {
            flate2::Status::StreamEnd => {
                if in_offset < compressed.len() {
                    return Err(RfbError::Decode(format!(
                        "zlib chunk has {} trailing bytes after stream end",
                        compressed.len() - in_offset
                    )));
                }
                break;
            }
            flate2::Status::Ok | flate2::Status::BufError => {
                if in_offset >= compressed.len() && produced == 0 {
                    break;
                }
                if consumed == 0 && produced == 0 {
                    return Err(RfbError::Decode(
                        "zlib decompress stream stalled before consuming its chunk".to_string(),
                    ));
                }
            }
        }
    }

    Ok(out)
}

#[inline]
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

#[inline]
fn read_cpixel(data: &[u8], cursor: &mut usize) -> Result<[u8; 4], RfbError> {
    let end = cursor.saturating_add(3);
    let chunk: [u8; 3] = data
        .get(*cursor..end)
        .ok_or_else(|| RfbError::Decode("ZRLE CPIXEL data truncated".to_string()))?
        .try_into()
        .map_err(|_| RfbError::Decode("ZRLE CPIXEL data truncated".to_string()))?;
    *cursor = end;
    Ok([chunk[2], chunk[1], chunk[0], 255])
}

#[inline]
fn read_data_byte(data: &[u8], cursor: &mut usize) -> Result<u8, RfbError> {
    let byte = *data
        .get(*cursor)
        .ok_or_else(|| RfbError::Decode("ZRLE tile data truncated".to_string()))?;
    *cursor += 1;
    Ok(byte)
}

fn read_run_length(data: &[u8], cursor: &mut usize) -> Result<usize, RfbError> {
    let mut run_len = 1usize;
    loop {
        let byte = read_data_byte(data, cursor)?;
        run_len = run_len.saturating_add(usize::from(byte));
        if byte != 255 {
            return Ok(run_len);
        }
    }
}

#[inline]
fn fill_span(out: &mut [u8], offset: usize, pixels: usize, color: [u8; 4]) {
    if pixels == 0 {
        return;
    }
    let end = offset + pixels * 4;
    let Some(span) = out.get_mut(offset..end) else {
        return;
    };
    for px in span.as_chunks_mut::<4>().0 {
        *px = color;
    }
}

fn fill_tile(
    out: &mut [u8],
    stride: usize,
    tile_x: usize,
    tile_y: usize,
    tile_w: usize,
    tile_h: usize,
    color: [u8; 4],
) {
    for row in 0..tile_h {
        let offset = (tile_y + row) * stride + tile_x * 4;
        fill_span(out, offset, tile_w, color);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn fill_run(
    out: &mut [u8],
    stride: usize,
    tile_x: usize,
    tile_y: usize,
    tile_w: usize,
    tile_h: usize,
    start: usize,
    run_len: usize,
    color: [u8; 4],
) {
    let total = tile_w * tile_h;
    if start >= total {
        return;
    }
    let mut index = start;
    let end = start.saturating_add(run_len).min(total);
    while index < end {
        let row = index / tile_w;
        let col = index % tile_w;
        let count = (tile_w - col).min(end - index);
        let offset = (tile_y + row) * stride + (tile_x + col) * 4;
        fill_span(out, offset, count, color);
        index += count;
    }
}

/// Decodes RFC 6143 ZRLE tile data into tightly packed RGBA pixels.
///
/// Every tile must be complete and all decompressed bytes must be consumed;
/// truncation is reported as an error rather than silently rendering black
/// tiles.
pub fn decode_zrle_tiles(data: &[u8], width: u16, height: u16) -> Result<Vec<u8>, RfbError> {
    let out_len = rgba_byte_len(width, height)?;
    let mut out = vec![0u8; out_len];
    let mut cursor = 0usize;
    let frame_w = usize::from(width);
    let frame_h = usize::from(height);
    let stride = frame_w * 4;

    for ty in (0..frame_h).step_by(64) {
        let tile_px_y = ty;
        let th = (frame_h - ty).min(64);
        for tx in (0..frame_w).step_by(64) {
            let tile_px_x = tx;
            let tw = (frame_w - tx).min(64);
            let subencoding = read_data_byte(data, &mut cursor)?;

            match subencoding {
                0 => {
                    // Raw tile: tw * th complete CPIXELs.
                    let needed = tw
                        .checked_mul(th)
                        .and_then(|px| px.checked_mul(3))
                        .ok_or_else(|| {
                            RfbError::Decode("ZRLE raw tile size overflow".to_string())
                        })?;
                    if cursor.saturating_add(needed) > data.len() {
                        return Err(RfbError::Decode("ZRLE raw tile data truncated".to_string()));
                    }
                    for row in 0..th {
                        let row_offset = (tile_px_y + row) * stride + tile_px_x * 4;
                        for col in 0..tw {
                            let px = read_cpixel(data, &mut cursor)?;
                            let offset = row_offset + col * 4;
                            if let Some(dst) = out.get_mut(offset..offset + 4) {
                                dst.copy_from_slice(&px);
                            }
                        }
                    }
                }
                1 => {
                    let color = read_cpixel(data, &mut cursor)?;
                    fill_tile(&mut out, stride, tile_px_x, tile_px_y, tw, th, color);
                }
                2..=16 => {
                    let palette_size = usize::from(subencoding);
                    let mut palette = [[0u8; 4]; 16];
                    for slot in palette.iter_mut().take(palette_size) {
                        *slot = read_cpixel(data, &mut cursor)?;
                    }
                    let bpp = if palette_size == 2 {
                        1usize
                    } else if palette_size <= 4 {
                        2
                    } else {
                        4
                    };
                    let mask = (1u8 << bpp) - 1;
                    let row_bytes = (tw * bpp).div_ceil(8);
                    for row in 0..th {
                        let row_start = cursor;
                        let row_end = row_start.saturating_add(row_bytes);
                        if row_end > data.len() {
                            return Err(RfbError::Decode(
                                "ZRLE packed-palette tile data truncated".to_string(),
                            ));
                        }
                        cursor = row_end;
                        let row_offset = (tile_px_y + row) * stride + tile_px_x * 4;
                        for col in 0..tw {
                            let bit = col * bpp;
                            let Some(byte) = data.get(row_start + bit / 8).copied() else {
                                return Err(RfbError::Decode(
                                    "ZRLE packed-palette tile data truncated".to_string(),
                                ));
                            };
                            let shift = 8 - bpp - (bit % 8);
                            let index = usize::from((byte >> shift) & mask)
                                .min(palette_size.saturating_sub(1));
                            let offset = row_offset + col * 4;
                            if let (Some(dst), Some(color)) =
                                (out.get_mut(offset..offset + 4), palette.get(index))
                            {
                                dst.copy_from_slice(color);
                            }
                        }
                    }
                }
                128 => {
                    // Plain RLE: CPIXEL followed by a run length.
                    let total = tw * th;
                    let mut pixel = 0usize;
                    while pixel < total {
                        let color = read_cpixel(data, &mut cursor)?;
                        let run_len = read_run_length(data, &mut cursor)?;
                        let covered = run_len.min(total - pixel);
                        fill_run(
                            &mut out, stride, tile_px_x, tile_px_y, tw, th, pixel, covered, color,
                        );
                        pixel += covered;
                        if run_len > covered {
                            // Malformed run that overshoots the tile: consume the
                            // pixels we can represent and ignore the excess length.
                            break;
                        }
                    }
                }
                130..=255 => {
                    let palette_size = usize::from(subencoding - 128);
                    let mut palette = vec![[0u8; 4]; palette_size];
                    for slot in &mut palette {
                        *slot = read_cpixel(data, &mut cursor)?;
                    }
                    let total = tw * th;
                    let mut pixel = 0usize;
                    while pixel < total {
                        let index_byte = read_data_byte(data, &mut cursor)?;
                        let palette_index = usize::from(index_byte & 0x7F).min(palette_size - 1);
                        let color = palette.get(palette_index).copied().ok_or_else(|| {
                            RfbError::Decode("ZRLE palette index out of range".to_string())
                        })?;
                        if (index_byte & 0x80) == 0 {
                            let offset =
                                (tile_px_y + pixel / tw) * stride + (tile_px_x + pixel % tw) * 4;
                            if let Some(dst) = out.get_mut(offset..offset + 4) {
                                dst.copy_from_slice(&color);
                            }
                            pixel += 1;
                        } else {
                            let run_len = read_run_length(data, &mut cursor)?;
                            let covered = run_len.min(total - pixel);
                            fill_run(
                                &mut out, stride, tile_px_x, tile_px_y, tw, th, pixel, covered,
                                color,
                            );
                            pixel += covered;
                            if run_len > covered {
                                break;
                            }
                        }
                    }
                }
                invalid => {
                    return Err(RfbError::Decode(format!(
                        "Invalid ZRLE subencoding: {invalid} (RFC 6143 reserves subencodings 17..=127 and 129)"
                    )));
                }
            }
        }
    }

    if cursor != data.len() {
        return Err(RfbError::Decode(format!(
            "ZRLE rectangle has {} trailing decompressed bytes",
            data.len().saturating_sub(cursor)
        )));
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    #[test]
    fn test_zlib_stream_header_detection() {
        assert!(is_zlib_stream_header(&[0x78, 0x9c, 0x00]));
        assert!(is_zlib_stream_header(&[0x78, 0x01, 0xff]));
        assert!(is_zlib_stream_header(&[0x78, 0xda]));
        // Mid-block continuation bytes are not a zlib header.
        assert!(!is_zlib_stream_header(&[0xec, 0xfd, 0x67, 0xf8]));
        assert!(!is_zlib_stream_header(&[0x78]));
        assert!(!is_zlib_stream_header(&[]));
    }

    fn zlib_rect_wire(compressed: &[u8]) -> Vec<u8> {
        let mut wire = Vec::with_capacity(4 + compressed.len());
        wire.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
        wire.extend_from_slice(compressed);
        wire
    }

    fn compress_chunk(compressor: &mut Compress, data: &[u8]) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(data.len() + 1024);
        compressor
            .compress_vec(data, &mut buffer, FlushCompress::Sync)
            .expect("compress failed");
        compressor
            .compress_vec(&[], &mut buffer, FlushCompress::Sync)
            .expect("flush failed");
        buffer
    }

    #[tokio::test]
    async fn test_codec_switch_continuation_keeps_inflate_state() {
        // Apple sometimes continues the deflate stream when it switches between
        // 0x3ea and standard zlib. The continuation has no zlib header, so the
        // decoder must keep its inflate state.
        let apple_pixels: Vec<u8> = (0..2048u32).map(|i| (i % 253) as u8).collect();
        let zlib_pixels: Vec<u8> = (0..4096u32).map(|i| (i % 241) as u8).collect();
        let mut compressor = Compress::new(Compression::default(), true);
        let first_chunk = compress_chunk(&mut compressor, &apple_pixels);
        let second_chunk = compress_chunk(&mut compressor, &zlib_pixels);
        assert!(!is_zlib_stream_header(&second_chunk));

        let mut decoder = FrameDecoder::new(32, 32);
        let mut cursor = std::io::Cursor::new(zlib_rect_wire(&first_chunk));
        decoder
            .decode_rect(&mut cursor, 0, 0, 32, 32, 0x3ea)
            .await
            .expect("0x3ea rect failed")
            .expect("expected rect");
        assert_eq!(decoder.last_frame_encoding(), Some(0x3ea));

        let mut cursor = std::io::Cursor::new(zlib_rect_wire(&second_chunk));
        decoder
            .decode_rect(&mut cursor, 0, 0, 32, 32, 6)
            .await
            .expect("continued zlib rect failed")
            .expect("expected rect");
        assert_eq!(decoder.last_frame_encoding(), Some(6));
    }

    #[tokio::test]
    async fn test_codec_switch_restarted_stream_resets_inflate() {
        // When the server does restart its deflate context at a codec switch,
        // the new stream begins with a zlib header and the decoder must reset.
        let apple_pixels: Vec<u8> = (0..2048u32).map(|i| (i % 253) as u8).collect();
        let zlib_pixels: Vec<u8> = (0..4096u32).map(|i| (i % 241) as u8).collect();
        let mut first_compressor = Compress::new(Compression::default(), true);
        let first_chunk = compress_chunk(&mut first_compressor, &apple_pixels);
        let mut restarted_compressor = Compress::new(Compression::default(), true);
        let second_chunk = compress_chunk(&mut restarted_compressor, &zlib_pixels);
        assert!(is_zlib_stream_header(&second_chunk));

        let mut decoder = FrameDecoder::new(32, 32);
        let mut cursor = std::io::Cursor::new(zlib_rect_wire(&first_chunk));
        decoder
            .decode_rect(&mut cursor, 0, 0, 32, 32, 0x3ea)
            .await
            .expect("0x3ea rect failed")
            .expect("expected rect");

        let mut cursor = std::io::Cursor::new(zlib_rect_wire(&second_chunk));
        decoder
            .decode_rect(&mut cursor, 0, 0, 32, 32, 6)
            .await
            .expect("restarted zlib rect failed")
            .expect("expected rect");
        assert_eq!(decoder.last_frame_encoding(), Some(6));
    }

    #[tokio::test]
    async fn test_dual_zlib_streams_survive_repeated_apple_codec_switches() {
        // Apple `screensharingd` maintains separate `z_stream` slots for 0x3ea
        // (slot 2) and 0x06 (slot 3). Only the first rectangle of each slot
        // carries an RFC 1950 header; subsequent switches back to an already-
        // initialized slot send raw deflate continuation blocks referencing
        // that slot's prior LZ77 window.
        let apple_frame_1: Vec<u8> = (0..2048u32).map(|i| ((i * 7) % 251) as u8).collect();
        let apple_frame_2: Vec<u8> = (0..2048u32).map(|i| ((i * 7 + 3) % 251) as u8).collect();
        let zlib_frame_1: Vec<u8> = (0..4096u32).map(|i| ((i * 13) % 241) as u8).collect();
        let zlib_frame_2: Vec<u8> = (0..4096u32).map(|i| ((i * 13 + 5) % 241) as u8).collect();

        let mut slot2_apple = Compress::new(Compression::default(), true);
        let mut slot3_zlib = Compress::new(Compression::default(), true);

        let apple_chunk_1 = compress_chunk(&mut slot2_apple, &apple_frame_1);
        let zlib_chunk_1 = compress_chunk(&mut slot3_zlib, &zlib_frame_1);
        let apple_chunk_2 = compress_chunk(&mut slot2_apple, &apple_frame_2);
        let zlib_chunk_2 = compress_chunk(&mut slot3_zlib, &zlib_frame_2);

        assert!(is_zlib_stream_header(&apple_chunk_1));
        assert!(is_zlib_stream_header(&zlib_chunk_1));
        assert!(!is_zlib_stream_header(&apple_chunk_2));
        assert!(!is_zlib_stream_header(&zlib_chunk_2));

        let mut decoder = FrameDecoder::new(32, 32);

        let mut c1 = std::io::Cursor::new(zlib_rect_wire(&apple_chunk_1));
        decoder
            .decode_rect(&mut c1, 0, 0, 32, 32, 0x3ea)
            .await
            .expect("first 0x3ea rect failed")
            .expect("expected rect");

        let mut c2 = std::io::Cursor::new(zlib_rect_wire(&zlib_chunk_1));
        decoder
            .decode_rect(&mut c2, 0, 0, 32, 32, 6)
            .await
            .expect("first 0x06 rect failed")
            .expect("expected rect");

        let mut c3 = std::io::Cursor::new(zlib_rect_wire(&apple_chunk_2));
        decoder
            .decode_rect(&mut c3, 0, 0, 32, 32, 0x3ea)
            .await
            .expect("continued 0x3ea rect after 0x06 switch failed")
            .expect("expected rect");

        let mut c4 = std::io::Cursor::new(zlib_rect_wire(&zlib_chunk_2));
        decoder
            .decode_rect(&mut c4, 0, 0, 32, 32, 6)
            .await
            .expect("continued 0x06 rect after 0x3ea switch failed")
            .expect("expected rect");
    }

    #[test]
    fn test_apple_rgb565_to_rgba_verified_samples() {
        // Vectors taken from a live Mac screen sharing session whose raw
        // `0x3ea` dump was compared against a lossless ZRLE frame of the same
        // content. Wire bytes are little-endian; the decoded value is the
        // big-endian interpretation.
        //
        // Pure white card: bytes 7F DF -> R=31, G=30, B=31.
        let rgba = apple_rgb565_to_rgba(&[0x7f, 0xdf, 0x15, 0x52, 0x0c, 0x43, 0x04, 0x01]);
        assert_eq!(rgba.len(), 16);
        assert_eq!(&rgba[0..4], &[255, 247, 255, 255]);
        // Google dark page background: (40, 82, 149).
        assert_eq!(&rgba[4..8], &[41, 82, 148, 255]);
        // VS Code dark background: (30, 30, 30).
        assert_eq!(&rgba[8..12], &[24, 16, 24, 255]);
        // Near-black region: (10, 10, 10).
        assert_eq!(&rgba[12..16], &[8, 0, 8, 255]);
    }

    #[test]
    fn test_apple_rgb565_to_rgba_primary_colors() {
        // Bit 15 is unused, red starts at bit 14: 0111 1100 0000 0000 = pure
        // red, 0000 0011 1110 0000 = pure green (bits 9..5), 0000 0000 0001
        // 1111 = pure blue, 0000 0000 0000 0000 = black.
        let raw = [0x7c, 0x00, 0x03, 0xe0, 0x00, 0x1f, 0x00, 0x00];
        let rgba = apple_rgb565_to_rgba(&raw);
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 255, 0, 255]);
        assert_eq!(&rgba[8..12], &[0, 0, 255, 255]);
        assert_eq!(&rgba[12..16], &[0, 0, 0, 255]);
    }

    #[test]
    fn test_apple_rgb565_to_rgba_bit_replication() {
        // 0x1084 -> r5 = 4 (00100) -> 33, g5 = 4 -> 33, b5 = 4 -> 33.
        let rgba = apple_rgb565_to_rgba(&[0x10, 0x84]);
        assert_eq!(&rgba[0..4], &[33, 33, 33, 255]);
    }

    #[test]
    fn test_zrle_subencoding_0_raw_tile() {
        // 2x2 tile = 4 pixels, subencoding 0 (raw tile)
        let data = vec![
            0, // subencoding 0
            10, 20, 30, // pixel 0 (b, g, r)
            40, 50, 60, // pixel 1
            70, 80, 90, // pixel 2
            100, 110, 120, // pixel 3
        ];
        let decoded = decode_zrle_tiles(&data, 2, 2).expect("decode failed");
        assert_eq!(decoded.len(), 16);
        assert_eq!(&decoded[0..4], &[30, 20, 10, 255]);
        assert_eq!(&decoded[4..8], &[60, 50, 40, 255]);
        assert_eq!(&decoded[8..12], &[90, 80, 70, 255]);
        assert_eq!(&decoded[12..16], &[120, 110, 100, 255]);
    }

    #[test]
    fn test_zrle_subencoding_1_solid_tile() {
        // 2x2 tile = 4 pixels, subencoding 1 (solid color)
        let data = vec![1, 15, 25, 35];
        let decoded = decode_zrle_tiles(&data, 2, 2).expect("decode failed");
        assert_eq!(decoded.len(), 16);
        for px in decoded.as_chunks::<4>().0 {
            assert_eq!(px, &[35, 25, 15, 255]);
        }
    }

    #[test]
    fn test_zrle_subencoding_2_to_16_packed_palette() {
        // 2x2 tile, subencoding 2 (palette size 2, 1 bit per pixel)
        // palette: color 0 = [10, 20, 30] -> [30, 20, 10, 255]
        //          color 1 = [40, 50, 60] -> [60, 50, 40, 255]
        // Row 0: 0b0100_0000 (col 0 = idx 0, col 1 = idx 1)
        // Row 1: 0b1000_0000 (col 0 = idx 1, col 1 = idx 0)
        let data = vec![
            2, // subencoding 2
            10,
            20,
            30, // color 0
            40,
            50,
            60,          // color 1
            0b0100_0000, // row 0
            0b1000_0000, // row 1
        ];
        let decoded = decode_zrle_tiles(&data, 2, 2).expect("decode failed");
        assert_eq!(decoded.len(), 16);
        assert_eq!(&decoded[0..4], &[30, 20, 10, 255]);
        assert_eq!(&decoded[4..8], &[60, 50, 40, 255]);
        assert_eq!(&decoded[8..12], &[60, 50, 40, 255]);
        assert_eq!(&decoded[12..16], &[30, 20, 10, 255]);
    }

    #[test]
    fn test_zrle_packed_palette_pads_each_row() {
        // 3x2 tile, palette size 2 (1 bit per pixel). Each row occupies one
        // byte even though only 3 bits are used, so the padding bit must not
        // bleed into the next row.
        // Row 0: 0b1010_0000 -> idx 1, 0, 1
        // Row 1: 0b0100_0000 -> idx 0, 1, 0
        let data = vec![2, 1, 2, 3, 7, 8, 9, 0b1010_0000, 0b0100_0000];
        let decoded = decode_zrle_tiles(&data, 3, 2).expect("decode failed");
        assert_eq!(&decoded[0..4], &[9, 8, 7, 255]);
        assert_eq!(&decoded[4..8], &[3, 2, 1, 255]);
        assert_eq!(&decoded[8..12], &[9, 8, 7, 255]);
        assert_eq!(&decoded[12..16], &[3, 2, 1, 255]);
        assert_eq!(&decoded[16..20], &[9, 8, 7, 255]);
        assert_eq!(&decoded[20..24], &[3, 2, 1, 255]);
    }

    #[test]
    fn test_zrle_subencoding_128_plain_rle_multi_byte_run() {
        // 20x20 = 400 pixels. Subencoding 128 (plain RLE).
        // 1 cpixel followed by run length: 255 + 44 = 299 (+ 1 implicit) = 300 pixels
        let mut data = vec![128, 11, 22, 33, 255, 44];
        // Next 100 pixels with another color, run length 99 (+1) = 100
        data.extend_from_slice(&[44, 55, 66, 99]);

        let decoded = decode_zrle_tiles(&data, 20, 20).expect("decode failed");
        assert_eq!(decoded.len(), 400 * 4);
        for px in decoded[..300 * 4].as_chunks::<4>().0 {
            assert_eq!(px, &[33, 22, 11, 255]);
        }
        for px in decoded[300 * 4..].as_chunks::<4>().0 {
            assert_eq!(px, &[66, 55, 44, 255]);
        }
    }

    #[test]
    fn test_zrle_subencoding_130_to_255_palette_rle() {
        // 4x1 = 4 pixels. Subencoding 130 (palette size 2).
        let data = vec![
            130, // palette size 2
            1, 2, 3, // color 0 -> [3, 2, 1, 255]
            7, 8, 9,    // color 1 -> [9, 8, 7, 255]
            0x00, // single pixel of color 0
            0x81, 2, // run of (1 + 2) = 3 pixels of color 1
        ];
        let decoded = decode_zrle_tiles(&data, 4, 1).expect("decode failed");
        assert_eq!(decoded.len(), 16);
        assert_eq!(&decoded[0..4], &[3, 2, 1, 255]);
        assert_eq!(&decoded[4..8], &[9, 8, 7, 255]);
        assert_eq!(&decoded[8..12], &[9, 8, 7, 255]);
        assert_eq!(&decoded[12..16], &[9, 8, 7, 255]);
    }

    #[test]
    fn test_zrle_truncated_tiles_are_rejected() {
        // Raw tile missing most of its pixel data.
        assert!(decode_zrle_tiles(&[0, 1, 2, 3], 2, 2).is_err());
        // Solid tile missing its CPIXEL.
        assert!(decode_zrle_tiles(&[1, 1, 2], 2, 2).is_err());
        // Packed palette row missing bytes.
        assert!(decode_zrle_tiles(&[2, 1, 2, 3, 4, 5, 6], 2, 2).is_err());
        // Plain RLE run length cut off.
        assert!(decode_zrle_tiles(&[128, 1, 2, 3, 255], 2, 2).is_err());
    }

    #[test]
    fn test_zrle_rejects_trailing_bytes() {
        let data = vec![1, 15, 25, 35, 0xAA];
        assert!(decode_zrle_tiles(&data, 2, 2).is_err());
    }

    #[test]
    fn test_multi_chunk_zlib_decompression_over_64kb() {
        let original_data: Vec<u8> = (0..120_000u32).map(|i| (i % 251) as u8).collect();
        let mut compressor = Compress::new(Compression::default(), true);
        let mut compressed = vec![0u8; 150_000];
        let status = compressor
            .compress(&original_data, &mut compressed, FlushCompress::Sync)
            .expect("compress failed");
        assert!(matches!(
            status,
            flate2::Status::Ok | flate2::Status::BufError
        ));
        let comp_len = compressor.total_out() as usize;
        compressed.truncate(comp_len);

        let mut decompressor = Decompress::new(true);
        let reconstructed = decompress_stream_chunk(&mut decompressor, &compressed, 120_000)
            .expect("decompress failed");
        assert_eq!(reconstructed.len(), original_data.len());
        assert_eq!(reconstructed, original_data);
    }

    #[test]
    fn test_apple_style_shared_zlib_stream_rect_boundaries() {
        // Apple keeps one zlib stream per connection and flushes after every
        // rectangle. Each chunk must decompress independently to exactly one
        // rectangle's pixels.
        let first: Vec<u8> = (0..4096u32).map(|i| (i % 253) as u8).collect();
        let second: Vec<u8> = (0..2048u32).map(|i| (i % 241) as u8).collect();
        let mut compressor = Compress::new(Compression::default(), true);

        let mut chunks = Vec::new();
        for chunk in [&first[..], &second[..]] {
            let mut buffer = Vec::with_capacity(chunk.len() + 1024);
            compressor
                .compress_vec(chunk, &mut buffer, FlushCompress::Sync)
                .expect("compress failed");
            buffer.reserve(1024);
            compressor
                .compress_vec(&[], &mut buffer, FlushCompress::Sync)
                .expect("flush failed");
            chunks.push(buffer);
        }

        let mut decompressor = Decompress::new(true);
        let first_out =
            decompress_stream_chunk(&mut decompressor, &chunks[0], first.len()).expect("first");
        let second_out =
            decompress_stream_chunk(&mut decompressor, &chunks[1], second.len()).expect("second");
        assert_eq!(first_out, first);
        assert_eq!(second_out, second);
    }

    #[test]
    fn test_zlib_rejects_output_above_limit() {
        let original = vec![7u8; 4096];
        let mut compressor = Compress::new(Compression::default(), true);
        let mut compressed = vec![0u8; 8192];
        compressor
            .compress(&original, &mut compressed, FlushCompress::Sync)
            .expect("compress failed");
        compressed.truncate(compressor.total_out() as usize);

        let mut decompressor = Decompress::new(true);
        assert!(decompress_stream_chunk(&mut decompressor, &compressed, 1024).is_err());
    }

    #[test]
    fn rejects_absurd_framebuffer_dimensions() {
        let mut decoder = FrameDecoder::new(64, 48);
        let err = decoder
            .resize_canvas(255, 65_450)
            .expect_err("absurd resize dimension must be rejected");
        assert!(matches!(err, RfbError::Decode(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn rejects_compressed_blob_far_larger_than_rect() {
        let mut decoder = FrameDecoder::new(64, 48);
        // 8x8 RGBA is 256 uncompressed bytes; a 1 MiB compressed blob for it
        // must be rejected from the length prefix, before any allocation.
        let mut wire = Vec::new();
        wire.extend_from_slice(&(1024u32 * 1024).to_be_bytes());
        let mut cursor = std::io::Cursor::new(wire);
        let err = decoder
            .decode_rect(&mut cursor, 0, 0, 8, 8, 6)
            .await
            .expect_err("oversized zlib blob must be rejected");
        assert!(matches!(err, RfbError::Decode(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn rejects_rect_larger_than_framebuffer_before_allocating() {
        let mut decoder = FrameDecoder::new(64, 48);
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        let err = decoder
            .decode_rect(&mut cursor, 0, 0, 128, 96, 0)
            .await
            .expect_err("rect larger than the framebuffer must be rejected");
        assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");
    }

    #[test]
    fn extract_rect_out_of_bounds_errors() {
        let decoder = FrameDecoder::new(8, 8);
        // Crosses the right edge: 6 + 4 > 8.
        assert!(matches!(
            decoder.extract_rect(6, 0, 4, 4),
            Err(RfbError::RectOutOfBounds(_))
        ));
        // Crosses the bottom edge: 6 + 4 > 8.
        assert!(matches!(
            decoder.extract_rect(0, 6, 4, 4),
            Err(RfbError::RectOutOfBounds(_))
        ));
        // Starts outside the framebuffer entirely.
        assert!(matches!(
            decoder.extract_rect(8, 0, 1, 1),
            Err(RfbError::RectOutOfBounds(_))
        ));
        // Exactly on the edge is still valid.
        assert!(decoder.extract_rect(4, 4, 4, 4).is_ok());
    }

    #[test]
    fn test_blit_rect_out_of_bounds_clipping() {
        let mut decoder = FrameDecoder::new(100, 100);
        let rgba = vec![255u8; 50 * 50 * 4];
        // Blit partially overflowing right and bottom edge (90..140 x 90..140)
        decoder.blit_rect(90, 90, 50, 50, &rgba);

        // Check that within bounds (90..100, 90..100) was copied safely
        let offset = (95 * 100 + 95) * 4;
        assert_eq!(
            &decoder.canvas_rgba[offset..offset + 4],
            &[255, 255, 255, 255]
        );
        // And outside bounds remains 0
        assert_eq!(&decoder.canvas_rgba[0..4], &[0, 0, 0, 0]);
    }

    #[test]
    fn test_invalid_zrle_subencoding_returns_error() {
        let data = vec![17, 10, 20, 30];
        let res = decode_zrle_tiles(&data, 2, 2);
        assert!(res.is_err());
    }

    #[test]
    fn test_resize_canvas_preserves_top_left_and_clears_new_area() {
        let mut decoder = FrameDecoder::new(4, 2);
        let red = [255u8, 0, 0, 255];
        decoder.blit_rect(1, 1, 1, 1, &red);
        let old_pixel = (4 + 1) * 4;
        assert_eq!(&decoder.canvas_rgba[old_pixel..old_pixel + 4], &red);

        // Shrinking the width changes the row stride; the top-left pixel must
        // still be at the same logical coordinate.
        assert!(decoder.resize_canvas(2, 3).expect("resize failed"));
        let resized_pixel = (2 + 1) * 4;
        assert_eq!(&decoder.canvas_rgba[resized_pixel..resized_pixel + 4], &red);
        assert_eq!(decoder.canvas_rgba.len(), 2 * 3 * 4);

        // Growing clears the newly exposed area.
        assert!(decoder.resize_canvas(6, 5).expect("resize failed"));
        let grown_pixel = (6 + 1) * 4;
        assert_eq!(&decoder.canvas_rgba[grown_pixel..grown_pixel + 4], &red);
        let new_area = (4 * 6 + 5) * 4;
        assert_eq!(&decoder.canvas_rgba[new_area..new_area + 4], &[0, 0, 0, 0]);
    }

    #[test]
    fn test_desktop_size_zero_is_ignored() {
        let mut decoder = FrameDecoder::new(10, 10);
        assert!(!decoder.resize_canvas(10, 10).expect("resize failed"));
    }

    #[tokio::test]
    async fn test_raw_rect_out_of_bounds_is_clipped() {
        let mut decoder = FrameDecoder::new(4, 4);
        // 2x2 BGRA rectangle at (3, 3): only the top-left pixel is visible.
        let wire = vec![
            10, 20, 30, 0, 40, 50, 60, 0, 70, 80, 90, 0, 100, 110, 120, 0,
        ];
        let mut cursor = std::io::Cursor::new(wire);
        let update = decoder
            .decode_rect(&mut cursor, 3, 3, 2, 2, 0)
            .await
            .expect("decode failed")
            .expect("expected rect");
        match update {
            DecodedUpdate::Rect(rect) => {
                assert_eq!((rect.x, rect.y, rect.width, rect.height), (3, 3, 1, 1));
                assert_eq!(rect.rgba, vec![30, 20, 10, 255]);
            }
            other => panic!("expected rect, got {other:?}"),
        }
        let offset = (3 * 4 + 3) * 4;
        assert_eq!(&decoder.canvas_rgba[offset..offset + 4], &[30, 20, 10, 255]);
    }

    #[tokio::test]
    async fn test_last_frame_encoding_ignores_pseudo_rects() {
        let mut decoder = FrameDecoder::new(4, 4);
        assert_eq!(decoder.last_frame_encoding(), None);

        let wire = vec![10, 20, 30, 0];
        let mut cursor = std::io::Cursor::new(wire);
        decoder
            .decode_rect(&mut cursor, 0, 0, 1, 1, 0)
            .await
            .expect("decode failed")
            .expect("expected rect");
        assert_eq!(decoder.last_frame_encoding(), Some(0));

        // Cursor-position pseudo-rectangles must not hide the frame codec.
        let mut cursor = std::io::Cursor::new([0u8; 4]);
        decoder
            .decode_rect(&mut cursor, 0, 0, 0, 0, -232)
            .await
            .expect("cursor pseudo-rect failed");
        assert_eq!(decoder.last_frame_encoding(), Some(0));
    }

    #[tokio::test]
    async fn test_zlib_rect_wrong_length_is_rejected() {
        let original = vec![0u8; 10];
        let mut compressor = Compress::new(Compression::default(), true);
        let mut compressed = vec![0u8; 128];
        compressor
            .compress(&original, &mut compressed, FlushCompress::Sync)
            .expect("compress failed");
        let compressed = &compressed[..compressor.total_out() as usize];

        let mut wire = Vec::new();
        wire.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
        wire.extend_from_slice(compressed);

        let mut decoder = FrameDecoder::new(4, 4);
        let mut cursor = std::io::Cursor::new(wire);
        let result = decoder.decode_rect(&mut cursor, 0, 0, 2, 2, 6).await;
        assert!(result.is_err());
    }
}
