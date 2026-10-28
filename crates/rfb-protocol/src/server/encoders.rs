use crate::RfbError;
use crate::geometry::Rect;
use crate::geometry::Size;
/// Encodes a rectangular region of 32-bit RGBA pixels as raw RFB pixels (RGBx / 32bpp).
pub fn encode_raw_rect(
    frame_rgba: &[u8],
    frame_width: u16,
    rx: u16,
    ry: u16,
    rw: u16,
    rh: u16,
) -> Vec<u8> {
    encode_raw_rect_with_format(frame_rgba, frame_width, rx, ry, rw, rh, false)
}

/// Encodes a rectangular region with optional Red/Blue swap when client requests BGRA.
#[expect(
    clippy::chunks_exact_to_as_chunks,
    reason = "the 4-byte chunk maps directly to the pixel loop"
)]
pub fn encode_raw_rect_with_format(
    frame_rgba: &[u8],
    frame_width: u16,
    rx: u16,
    ry: u16,
    rw: u16,
    rh: u16,
    swap_rb: bool,
) -> Vec<u8> {
    let mut out = Vec::with_capacity((rw as usize) * (rh as usize) * 4);
    let fw = frame_width as usize;

    for row in 0..(rh as usize) {
        let y = (ry as usize) + row;
        let start = (y * fw + (rx as usize)) * 4;
        let len = (rw as usize) * 4;
        if let Some(slice) = frame_rgba.get(start..start + len) {
            if swap_rb {
                for px in slice.chunks_exact(4) {
                    let Some(&[blue, green, red, alpha]) = px.first_chunk::<4>() else {
                        continue;
                    };
                    out.extend_from_slice(&[red, green, blue, alpha]);
                }
            } else {
                out.extend_from_slice(slice);
            }
        }
    }

    out
}

/// Encodes a rectangular region using standard RFB ZRLE (Encoding 16) with a one-off compressor.
pub fn encode_zrle_rect(
    frame_rgba: &[u8],
    frame_width: u16,
    rx: u16,
    ry: u16,
    rw: u16,
    rh: u16,
) -> Result<Vec<u8>, RfbError> {
    let mut compressor = flate2::Compress::new(flate2::Compression::default(), true);
    encode_zrle_rect_stream(&mut compressor, frame_rgba, frame_width, rx, ry, rw, rh)
}

/// Encodes a rectangular region using standard RFB ZRLE (Encoding 16) across a persistent
/// per-client `flate2::Compress` stream, flushed using `FlushCompress::Sync`.
///
/// Converts RGBA pixels into 3-byte CPIXELs in `[B, G, R]` order matching the standard
/// RFB ZRLE tile decoder specification.
#[expect(
    clippy::indexing_slicing,
    reason = "every pixel read is guarded by off + 3 <= frame_rgba.len(); palette slots are bounded by the 16-entry array"
)]
pub fn encode_zrle_rect_stream(
    compressor: &mut flate2::Compress,
    frame_rgba: &[u8],
    frame_width: u16,
    rx: u16,
    ry: u16,
    rw: u16,
    rh: u16,
) -> Result<Vec<u8>, RfbError> {
    let tile_size = 64usize;
    let num_tiles_x = (rw as usize).div_ceil(tile_size);
    let num_tiles_y = (rh as usize).div_ceil(tile_size);
    let fw = frame_width as usize;

    let mut uncompressed = Vec::new();

    for ty in 0..num_tiles_y {
        let tile_y = ty * tile_size;
        let th = (tile_size).min(rh as usize - tile_y);

        for tx in 0..num_tiles_x {
            let tile_x = tx * tile_size;
            let tw = (tile_size).min(rw as usize - tile_x);

            // Collect at most 16 unique 24-bit CPIXELs (in [B, G, R] order per
            // RFB ZRLE spec). A 17th distinct colour means the tile must be raw
            // encoded, so stop scanning immediately instead of comparing every
            // remaining pixel against a growing palette.
            let mut palette = [[0u8; 3]; 16];
            let mut palette_len = 0usize;
            let mut too_many = false;
            let mut is_solid = true;
            let mut first_color = None;

            'scan: for r in 0..th {
                let py = (ry as usize) + tile_y + r;
                let px_start = (rx as usize) + tile_x;
                let row_start = (py * fw + px_start) * 4;

                for c in 0..tw {
                    let off = row_start + c * 4;
                    if off + 3 <= frame_rgba.len() {
                        let cpix = [frame_rgba[off + 2], frame_rgba[off + 1], frame_rgba[off]];
                        match first_color {
                            None => first_color = Some(cpix),
                            Some(first) if first != cpix => is_solid = false,
                            Some(_) => {}
                        }
                        if !palette[..palette_len].contains(&cpix) {
                            if palette_len < palette.len() {
                                palette[palette_len] = cpix;
                                palette_len += 1;
                            } else {
                                too_many = true;
                                break 'scan;
                            }
                        }
                    }
                }
            }

            if is_solid {
                if let Some(col) = first_color {
                    // Subencoding 1 = Solid tile: 1 byte subencoding + 3 bytes CPIXEL [B, G, R]
                    uncompressed.push(1);
                    uncompressed.extend_from_slice(&col);
                } else {
                    uncompressed.push(0);
                }
            } else if !too_many && palette_len >= 2 {
                // Subencoding 2..=16 = Packed palette
                let p_size = u8::try_from(palette_len).unwrap_or(16);
                uncompressed.push(p_size);
                for col in &palette[..palette_len] {
                    uncompressed.extend_from_slice(col);
                }

                // Pack pixel indices
                let bits_per_pixel = if p_size == 2 {
                    1
                } else if p_size <= 4 {
                    2
                } else {
                    4
                };

                let mut current_byte = 0u8;
                let mut bits_in_byte = 0;

                for r in 0..th {
                    let py = (ry as usize) + tile_y + r;
                    let px_start = (rx as usize) + tile_x;
                    let row_start = (py * fw + px_start) * 4;

                    for c in 0..tw {
                        let off = row_start + c * 4;
                        let cpix = if off + 3 <= frame_rgba.len() {
                            [frame_rgba[off + 2], frame_rgba[off + 1], frame_rgba[off]]
                        } else {
                            [0, 0, 0]
                        };
                        let idx = u8::try_from(
                            palette[..palette_len]
                                .iter()
                                .position(|&x| x == cpix)
                                .unwrap_or(0),
                        )
                        .unwrap_or(0);

                        current_byte = (current_byte << bits_per_pixel) | idx;
                        bits_in_byte += bits_per_pixel;

                        if bits_in_byte == 8 {
                            uncompressed.push(current_byte);
                            current_byte = 0;
                            bits_in_byte = 0;
                        }
                    }

                    if bits_in_byte > 0 {
                        current_byte <<= 8 - bits_in_byte;
                        uncompressed.push(current_byte);
                        current_byte = 0;
                        bits_in_byte = 0;
                    }
                }
            } else {
                // Subencoding 0 = Raw tile: 1 byte subencoding + (tw * th * 3) bytes [B, G, R]
                uncompressed.push(0);
                for r in 0..th {
                    let py = (ry as usize) + tile_y + r;
                    let px_start = (rx as usize) + tile_x;
                    let row_start = (py * fw + px_start) * 4;

                    for c in 0..tw {
                        let off = row_start + c * 4;
                        if off + 3 <= frame_rgba.len() {
                            uncompressed.push(frame_rgba[off + 2]);
                            uncompressed.push(frame_rgba[off + 1]);
                            uncompressed.push(frame_rgba[off]);
                        } else {
                            uncompressed.extend_from_slice(&[0, 0, 0]);
                        }
                    }
                }
            }
        }
    }

    // Compress with persistent zlib stream flushed with FlushCompress::Sync
    let mut compressed = Vec::with_capacity(uncompressed.len() + 1024);
    let mut in_offset = 0usize;
    while in_offset < uncompressed.len() {
        compressed.reserve(16384);
        let before_in = compressor.total_in();
        compressor
            .compress_vec(
                uncompressed.get(in_offset..).unwrap_or_default(),
                &mut compressed,
                flate2::FlushCompress::None,
            )
            .map_err(|e| RfbError::Decode(format!("ZRLE zlib compress failed: {e}")))?;
        let consumed = usize::try_from(compressor.total_in() - before_in)
            .map_err(|_| RfbError::Decode("ZRLE input offset exceeds usize".to_string()))?;
        in_offset += consumed;
    }
    compressed.reserve(16384);
    compressor
        .compress_vec(&[], &mut compressed, flate2::FlushCompress::Sync)
        .map_err(|e| RfbError::Decode(format!("ZRLE zlib sync flush failed: {e}")))?;

    let mut output = Vec::with_capacity(4 + compressed.len());
    let compressed_len = u32::try_from(compressed.len()).map_err(|_| {
        RfbError::Protocol(format!(
            "ZRLE compressed rectangle length {} exceeds u32",
            compressed.len()
        ))
    })?;
    output.extend_from_slice(&compressed_len.to_be_bytes());
    output.extend_from_slice(&compressed);

    Ok(output)
}

/// Encodes a dirty rectangle using OrchardStream SIMD 64-bit XOR delta + LZ4 or Zstd level 1 compression.
/// When `is_keyframe` is true, sends raw frame pixels without XOR delta (flags & 0x01 == 0),
/// allowing late joiners or resolution resizes to heal their canvas immediately.
#[expect(
    clippy::too_many_arguments,
    clippy::chunks_exact_to_as_chunks,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[expect(
    clippy::indexing_slicing,
    reason = "the rectangle was validated against the frame and previous-frame buffers with checked arithmetic above"
)]
pub fn encode_orchard_xor_rect(
    curr_frame: &[u8],
    prev_frame: &mut [u8],
    frame_width: u16,
    rx: u16,
    ry: u16,
    rw: u16,
    rh: u16,
    use_lz4: bool,
    is_keyframe: bool,
) -> Result<Vec<u8>, RfbError> {
    let stride = (frame_width as usize) * 4;
    let row_bytes = (rw as usize) * 4;
    let total_bytes = (rw as usize) * (rh as usize) * 4;

    let frame_height = curr_frame.len().checked_div(stride).unwrap_or(0);
    let fb = Size::new(frame_width, u16::try_from(frame_height).unwrap_or(u16::MAX));
    if Rect::new(rx, ry, rw, rh).checked_within(fb).is_none() {
        return Err(RfbError::RectOutOfBounds(format!(
            "rect ({rx}, {ry}) {rw}x{rh} exceeds framebuffer {frame_width}x{frame_height}"
        )));
    }
    let last_row_end = usize::from(ry)
        .checked_add(usize::from(rh))
        .and_then(|y_end| y_end.checked_mul(stride))
        .ok_or_else(|| {
            RfbError::RectOutOfBounds(format!(
                "rect ({rx}, {ry}) {rw}x{rh} offset overflows usize"
            ))
        })?;
    if last_row_end > prev_frame.len() {
        return Err(RfbError::RectOutOfBounds(format!(
            "rect ({rx}, {ry}) {rw}x{rh} exceeds the {} byte previous-frame buffer",
            prev_frame.len()
        )));
    }

    let mut delta = vec![0u8; total_bytes];

    for row in 0..(rh as usize) {
        let curr_y = (ry as usize) + row;
        let frame_offset = curr_y * stride + (rx as usize) * 4;
        let delta_offset = row * row_bytes;

        let curr_slice = &curr_frame[frame_offset..frame_offset + row_bytes];
        let prev_slice = &mut prev_frame[frame_offset..frame_offset + row_bytes];
        let delta_slice = &mut delta[delta_offset..delta_offset + row_bytes];

        if is_keyframe {
            delta_slice.copy_from_slice(curr_slice);
            prev_slice.copy_from_slice(curr_slice);
        } else {
            let chunks_c = curr_slice.chunks_exact(8);
            let rem_c = chunks_c.remainder();

            let mut chunks_p = prev_slice.chunks_exact_mut(8);
            let mut chunks_d = delta_slice.chunks_exact_mut(8);

            for (d_chunk, (c_chunk, p_chunk)) in
                chunks_d.by_ref().zip(chunks_c.zip(chunks_p.by_ref()))
            {
                let c_val = u64::from_ne_bytes(c_chunk.try_into().unwrap_or_default());
                let p_val = u64::from_ne_bytes((*p_chunk).try_into().unwrap_or_default());
                d_chunk.copy_from_slice(&(c_val ^ p_val).to_ne_bytes());
                p_chunk.copy_from_slice(c_chunk);
            }

            let rem_p = chunks_p.into_remainder();
            let rem_d = chunks_d.into_remainder();

            for (d, (&c, p)) in rem_d.iter_mut().zip(rem_c.iter().zip(rem_p.iter_mut())) {
                *d = c ^ *p;
                *p = c;
            }
        }
    }

    let xor_flag = u8::from(!is_keyframe);
    let flags: u8 = xor_flag | if use_lz4 { 0x02 } else { 0x00 };
    let uncompressed_len = u32::try_from(total_bytes).map_err(|_| {
        RfbError::Protocol(format!(
            "OrchardStream uncompressed rectangle length {total_bytes} exceeds u32"
        ))
    })?;

    let compressed_bytes = if use_lz4 {
        lz4_flex::compress(&delta)
    } else {
        zstd::bulk::compress(&delta, 1)
            .map_err(|e| RfbError::Protocol(format!("Zstd compression failed: {e}")))?
    };

    let mut payload = Vec::with_capacity(5 + compressed_bytes.len());
    payload.push(flags);
    payload.extend_from_slice(&uncompressed_len.to_le_bytes());
    payload.extend_from_slice(&compressed_bytes);
    Ok(payload)
}

/// Builds a standard RFB 3.8 `ServerCutText` (msg_type 3) packet:
/// `[3u8, 0, 0, 0, len: u32 BE, text_bytes...]`
pub fn build_server_cut_text(text: &str) -> Vec<u8> {
    let max = usize::try_from(u32::MAX).unwrap_or(usize::MAX);
    let bytes = text.as_bytes().get(..max).unwrap_or(text.as_bytes());
    let mut out = Vec::with_capacity(8 + bytes.len());
    out.extend_from_slice(&[3u8, 0, 0, 0]);
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes());
    out.extend_from_slice(bytes);
    out
}
