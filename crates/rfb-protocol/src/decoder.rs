//! Complete Framebuffer Decoder supporting Raw (0), CopyRect (1), Zlib (6),
//! ZRLE (16) (all subencodings 0..=255), RichCursor (-239), CursorPos (-232),
//! DesktopSize (-223), and ExtendedDesktopSize (-308).

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use flate2::{Decompress, FlushDecompress};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::{DirtyRect, RfbError};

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
    zrle_stream: Decompress,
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

impl FrameDecoder {
    pub fn new(width: u16, height: u16) -> Self {
        Self {
            width,
            height,
            canvas_rgba: vec![0u8; (width as usize) * (height as usize) * 4],
            zlib_stream: Decompress::new(true),
            zrle_stream: Decompress::new(true),
        }
    }

    pub async fn decode_rect<R: AsyncReadExt + Unpin>(
        &mut self,
        stream: &mut R,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        encoding: i32,
    ) -> Result<Option<DecodedUpdate>, RfbError> {
        match encoding {
            0 => {
                let byte_len = (w as usize) * (h as usize) * 4;
                let mut raw = vec![0u8; byte_len];
                stream.read_exact(&mut raw).await?;
                bgra_to_rgba_in_place(&mut raw);
                self.blit_rect(x, y, w, h, &raw);
                Ok(Some(DecodedUpdate::Rect(DirtyRect {
                    x,
                    y,
                    width: w,
                    height: h,
                    rgba_base64: BASE64.encode(&raw),
                })))
            }
            1 => {
                let src_x = stream.read_u16().await?;
                let src_y = stream.read_u16().await?;
                let copied = self.extract_rect(src_x, src_y, w, h);
                self.blit_rect(x, y, w, h, &copied);
                Ok(Some(DecodedUpdate::Rect(DirtyRect {
                    x,
                    y,
                    width: w,
                    height: h,
                    rgba_base64: BASE64.encode(&copied),
                })))
            }
            6 => {
                let compressed_len = stream.read_u32().await? as usize;
                let mut compressed = vec![0u8; compressed_len];
                stream.read_exact(&mut compressed).await?;

                let expected_len = (w as usize) * (h as usize) * 4;
                let mut out = vec![0u8; expected_len];
                self.zlib_stream
                    .decompress(&compressed, &mut out, FlushDecompress::Sync)
                    .map_err(|e| RfbError::Decode(format!("Zlib decompress error: {e}")))?;
                bgra_to_rgba_in_place(&mut out);
                self.blit_rect(x, y, w, h, &out);
                Ok(Some(DecodedUpdate::Rect(DirtyRect {
                    x,
                    y,
                    width: w,
                    height: h,
                    rgba_base64: BASE64.encode(&out),
                })))
            }
            16 => {
                let compressed_len = stream.read_u32().await? as usize;
                let mut compressed = vec![0u8; compressed_len];
                stream.read_exact(&mut compressed).await?;

                let max_uncompressed = (w as usize) * (h as usize) * 5 + 8192;
                let mut decompressed = vec![0u8; max_uncompressed];
                let before_out = self.zrle_stream.total_out();
                self.zrle_stream
                    .decompress(&compressed, &mut decompressed, FlushDecompress::Sync)
                    .map_err(|e| RfbError::Decode(format!("ZRLE decompress error: {e}")))?;
                let produced = (self.zrle_stream.total_out() - before_out) as usize;
                decompressed.truncate(produced);

                let rgba = decode_zrle_tiles(&decompressed, w, h)?;
                self.blit_rect(x, y, w, h, &rgba);
                Ok(Some(DecodedUpdate::Rect(DirtyRect {
                    x,
                    y,
                    width: w,
                    height: h,
                    rgba_base64: BASE64.encode(&rgba),
                })))
            }
            -223 => {
                self.width = w;
                self.height = h;
                self.canvas_rgba
                    .resize((w as usize) * (h as usize) * 4, 0u8);
                Ok(Some(DecodedUpdate::Resized {
                    width: w,
                    height: h,
                }))
            }
            -308 => {
                let num_screens = stream.read_u8().await? as usize;
                let mut pad = [0u8; 3];
                stream.read_exact(&mut pad).await?;
                let mut screens_buf = vec![0u8; num_screens * 16];
                stream.read_exact(&mut screens_buf).await?;
                if w > 0 && h > 0 {
                    self.width = w;
                    self.height = h;
                    self.canvas_rgba
                        .resize((w as usize) * (h as usize) * 4, 0u8);
                }
                Ok(Some(DecodedUpdate::Resized {
                    width: self.width,
                    height: self.height,
                }))
            }
            -232 => Ok(Some(DecodedUpdate::CursorMoved { x, y })),
            -239 => {
                let pixel_len = (w as usize) * (h as usize) * 4;
                let mask_row_bytes = (w as usize).div_ceil(8);
                let mask_len = mask_row_bytes * (h as usize);
                let mut pixels = vec![0u8; pixel_len];
                let mut mask = vec![0u8; mask_len];
                stream.read_exact(&mut pixels).await?;
                stream.read_exact(&mut mask).await?;

                for row in 0..(h as usize) {
                    for col in 0..(w as usize) {
                        let px_idx = (row * (w as usize) + col) * 4;
                        let mask_byte = mask[row * mask_row_bytes + (col / 8)];
                        let bit = (mask_byte >> (7 - (col % 8))) & 1;
                        pixels.swap(px_idx, px_idx + 2);
                        pixels[px_idx + 3] = if bit == 1 { 255 } else { 0 };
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
            _ => Ok(None),
        }
    }

    pub fn blit_rect(&mut self, x: u16, y: u16, w: u16, h: u16, rgba: &[u8]) {
        let stride = (self.width as usize) * 4;
        let src_row_bytes = (w as usize) * 4;
        for row in 0..(h as usize) {
            let dst_y = (y as usize) + row;
            if dst_y >= self.height as usize || (x as usize) >= self.width as usize {
                break;
            }
            let copy_w = (w as usize).min((self.width as usize) - (x as usize));
            let copy_bytes = copy_w * 4;
            let dst_offset = dst_y * stride + (x as usize) * 4;
            let src_offset = row * src_row_bytes;
            if dst_offset + copy_bytes <= self.canvas_rgba.len()
                && src_offset + copy_bytes <= rgba.len()
            {
                self.canvas_rgba[dst_offset..dst_offset + copy_bytes]
                    .copy_from_slice(&rgba[src_offset..src_offset + copy_bytes]);
            }
        }
    }

    pub fn extract_rect(&self, src_x: u16, src_y: u16, w: u16, h: u16) -> Vec<u8> {
        let stride = (self.width as usize) * 4;
        let row_bytes = (w as usize) * 4;
        let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
        for row in 0..(h as usize) {
            let sy = (src_y as usize) + row;
            if sy >= self.height as usize {
                break;
            }
            let src_offset = sy * stride + (src_x as usize) * 4;
            let dst_offset = row * row_bytes;
            if src_offset + row_bytes <= self.canvas_rgba.len() {
                out[dst_offset..dst_offset + row_bytes]
                    .copy_from_slice(&self.canvas_rgba[src_offset..src_offset + row_bytes]);
            }
        }
        out
    }
}

#[inline]
pub fn bgra_to_rgba_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }
}

#[inline]
fn read_cpixel(data: &[u8], cursor: &mut usize) -> [u8; 4] {
    if *cursor + 3 <= data.len() {
        let b = data[*cursor];
        let g = data[*cursor + 1];
        let r = data[*cursor + 2];
        *cursor += 3;
        [r, g, b, 255]
    } else {
        *cursor = data.len();
        [0, 0, 0, 255]
    }
}

pub fn decode_zrle_tiles(data: &[u8], width: u16, height: u16) -> Result<Vec<u8>, RfbError> {
    let mut out = vec![0u8; (width as usize) * (height as usize) * 4];
    let mut cursor = 0usize;

    for ty in (0..height).step_by(64) {
        let th = (height - ty).min(64) as usize;
        for tx in (0..width).step_by(64) {
            let tw = (width - tx).min(64) as usize;
            if cursor >= data.len() {
                return Ok(out);
            }
            let subencoding = data[cursor];
            cursor += 1;

            let write_tile_pixel = |out: &mut [u8], idx_in_tile: usize, rgba: [u8; 4]| {
                let row = idx_in_tile / tw;
                let col = idx_in_tile % tw;
                let dst = (((ty as usize) + row) * (width as usize) + ((tx as usize) + col)) * 4;
                if dst + 4 <= out.len() {
                    out[dst..dst + 4].copy_from_slice(&rgba);
                }
            };

            match subencoding {
                0 => {
                    for i in 0..(tw * th) {
                        let px = read_cpixel(data, &mut cursor);
                        write_tile_pixel(&mut out, i, px);
                    }
                }
                1 => {
                    let px = read_cpixel(data, &mut cursor);
                    for i in 0..(tw * th) {
                        write_tile_pixel(&mut out, i, px);
                    }
                }
                2..=16 => {
                    let palette_size = subencoding as usize;
                    let mut palette = [[0u8; 4]; 16];
                    for p in palette.iter_mut().take(palette_size) {
                        *p = read_cpixel(data, &mut cursor);
                    }
                    let bpp = if palette_size == 2 {
                        1
                    } else if palette_size <= 4 {
                        2
                    } else {
                        4
                    };
                    let mask = (1u8 << bpp) - 1;
                    for row in 0..th {
                        let mut bits_left = 0u8;
                        let mut current_byte = 0u8;
                        for col in 0..tw {
                            if bits_left == 0 {
                                current_byte = if cursor < data.len() {
                                    let b = data[cursor];
                                    cursor += 1;
                                    b
                                } else {
                                    0
                                };
                                bits_left = 8;
                            }
                            bits_left -= bpp;
                            let pal_idx = ((current_byte >> bits_left) & mask) as usize;
                            write_tile_pixel(
                                &mut out,
                                row * tw + col,
                                palette[pal_idx.min(palette_size - 1)],
                            );
                        }
                    }
                }
                17..=127 => {
                    let palette_size = (subencoding as usize).min(127);
                    let mut palette = vec![[0u8; 4]; palette_size];
                    for p in &mut palette {
                        *p = read_cpixel(data, &mut cursor);
                    }
                    for i in 0..(tw * th) {
                        let idx = if cursor < data.len() {
                            let b = data[cursor] as usize;
                            cursor += 1;
                            b
                        } else {
                            0
                        };
                        write_tile_pixel(&mut out, i, palette[idx.min(palette_size - 1)]);
                    }
                }
                128 => {
                    let total_pixels = tw * th;
                    let mut p_idx = 0usize;
                    while p_idx < total_pixels && cursor < data.len() {
                        let px = read_cpixel(data, &mut cursor);
                        let mut run_len = 1usize;
                        while cursor < data.len() {
                            let b = data[cursor];
                            cursor += 1;
                            run_len += b as usize;
                            if b != 255 {
                                break;
                            }
                        }
                        for _ in 0..run_len {
                            if p_idx >= total_pixels {
                                break;
                            }
                            write_tile_pixel(&mut out, p_idx, px);
                            p_idx += 1;
                        }
                    }
                }
                130..=255 => {
                    let palette_size = (subencoding - 128) as usize;
                    let mut palette = vec![[0u8; 4]; palette_size];
                    for p in &mut palette {
                        *p = read_cpixel(data, &mut cursor);
                    }
                    let total_pixels = tw * th;
                    let mut p_idx = 0usize;
                    while p_idx < total_pixels && cursor < data.len() {
                        let index_byte = data[cursor];
                        cursor += 1;
                        let pal_idx = (index_byte & 0x7F) as usize;
                        let color = palette[pal_idx.min(palette_size.saturating_sub(1))];
                        if (index_byte & 0x80) == 0 {
                            write_tile_pixel(&mut out, p_idx, color);
                            p_idx += 1;
                        } else {
                            let mut run_len = 1usize;
                            while cursor < data.len() {
                                let b = data[cursor];
                                cursor += 1;
                                run_len += b as usize;
                                if b != 255 {
                                    break;
                                }
                            }
                            for _ in 0..run_len {
                                if p_idx >= total_pixels {
                                    break;
                                }
                                write_tile_pixel(&mut out, p_idx, color);
                                p_idx += 1;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(out)
}
