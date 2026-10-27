//! High-Performance RFB 3.8 Server Engine
//!
//! Provides TCP listener hosting, VNC challenge-response / PIN authentication,
//! multi-client frame broadcasting with continuous updates and ZRLE/Raw rectangle encoding.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, Notify, broadcast, mpsc};

use crate::auth::compute_vnc_response;
use crate::encodings::PixelFormat;
use crate::geometry::{Rect, Size};
use crate::limits::{
    DEFAULT_IDLE_TIMEOUT, HANDSHAKE_TIMEOUT, MAX_CUT_TEXT_LEN, MAX_FILE_CHUNK_LEN,
    MAX_WIRE_CONTROL_LEN,
};
use crate::{OrchardWireControl, RfbError};

/// Authentication configuration for the RFB host server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostAuthMode {
    None,
    Pin(String),
    Password(String),
}

/// Host server configuration options.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub bind_addr: String,
    pub port: u16,
    pub auth_mode: HostAuthMode,
    pub name: String,
    pub width: u16,
    pub height: u16,
    #[serde(default)]
    pub default_view_only: bool,
}

/// A frame broadcast from the screen capturer to all active RFB clients.
#[derive(Debug, Clone)]
pub struct ServerFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    pub dirty_rects: Vec<ServerRect>,
    pub cursor_pos: Option<(u16, u16)>,
}

/// A frame whose pixel buffer is shared between viewers instead of cloned.
///
/// `tokio::sync::broadcast` clones the value once per receiver, so the old
/// `ServerFrame` copied the full RGBA frame for every connected guest. With
/// `Arc<[u8]>` the clone only bumps a reference count.
#[derive(Debug, Clone)]
pub struct SharedServerFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Arc<[u8]>,
    pub dirty_rects: Vec<ServerRect>,
    pub cursor_pos: Option<(u16, u16)>,
}

impl SharedServerFrame {
    /// Builds a shared frame from any pixel buffer that converts into `Arc<[u8]>`.
    pub fn new(
        width: u16,
        height: u16,
        rgba: impl Into<Arc<[u8]>>,
        dirty_rects: Vec<ServerRect>,
        cursor_pos: Option<(u16, u16)>,
    ) -> Self {
        Self {
            width,
            height,
            rgba: rgba.into(),
            dirty_rects,
            cursor_pos,
        }
    }
}

trait FrameView: Clone + Send + 'static {
    fn width(&self) -> u16;
    fn height(&self) -> u16;
    fn rgba(&self) -> &[u8];
    fn dirty_rects(&self) -> &[ServerRect];
    fn cursor_pos(&self) -> Option<(u16, u16)>;
}

impl FrameView for ServerFrame {
    fn width(&self) -> u16 {
        self.width
    }

    fn height(&self) -> u16 {
        self.height
    }

    fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn dirty_rects(&self) -> &[ServerRect] {
        &self.dirty_rects
    }

    fn cursor_pos(&self) -> Option<(u16, u16)> {
        self.cursor_pos
    }
}

impl FrameView for SharedServerFrame {
    fn width(&self) -> u16 {
        self.width
    }

    fn height(&self) -> u16 {
        self.height
    }

    fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    fn dirty_rects(&self) -> &[ServerRect] {
        &self.dirty_rects
    }

    fn cursor_pos(&self) -> Option<(u16, u16)> {
        self.cursor_pos
    }
}

/// Damaged rectangle coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// Events emitted by connected RFB guest viewers.
#[derive(Debug, Clone)]
pub enum GuestEvent {
    ClientConnected {
        guest_id: String,
        addr: String,
    },
    ClientDisconnected {
        guest_id: String,
    },
    Pointer {
        guest_id: String,
        button_mask: u8,
        x: u16,
        y: u16,
    },
    Key {
        guest_id: String,
        down: bool,
        keysym: u32,
    },
    Clipboard {
        guest_id: String,
        text: String,
    },
    QualityModeChanged {
        guest_id: String,
        mode: String,
    },
    FileChunk {
        guest_id: String,
        transfer_id: u32,
        file_name: String,
        offset: u64,
        total_bytes: u64,
        data: Vec<u8>,
        is_last: bool,
    },
    SwitchDisplay {
        guest_id: String,
        display_id: u32,
    },
}

/// Active guest session details.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestInfo {
    pub id: String,
    pub addr: String,
    pub connected_at_secs: u64,
    pub view_only: bool,
}

#[derive(Debug, Deserialize)]
struct WireChunk {
    transfer_id: u32,
    file_name: String,
    offset: u64,
    total_bytes: u64,
    data: Vec<u8>,
    is_last: bool,
}

/// One parsed client-to-server RFB message.
///
/// Parsing happens before the view-only gate so every payload is consumed
/// exactly once, keeping the stream aligned even when the message is dropped.
#[derive(Debug)]
enum ClientMessage {
    SetPixelFormat { bgra: bool },
    SetEncodings(Vec<i32>),
    FramebufferUpdateRequest { full: bool },
    Key { down: bool, keysym: u32 },
    Pointer { button_mask: u8, x: u16, y: u16 },
    CutText(Vec<u8>),
    EnableContinuousUpdates,
    FileChunk(WireChunk),
    Control(OrchardWireControl),
    Unknown,
}

impl ClientMessage {
    /// True when acting on this message could change host state (input,
    /// clipboard, display, or encoder quality). A view-only guest may still
    /// send the messages that only describe its own stream.
    fn requires_control(&self) -> bool {
        match self {
            Self::Key { .. } | Self::Pointer { .. } | Self::CutText(_) | Self::FileChunk(_) => true,
            Self::Control(control) => matches!(
                control,
                OrchardWireControl::SetQualityMode { .. }
                    | OrchardWireControl::SwitchDisplay { .. }
            ),
            Self::SetPixelFormat { .. }
            | Self::SetEncodings(_)
            | Self::FramebufferUpdateRequest { .. }
            | Self::EnableContinuousUpdates
            | Self::Unknown => false,
        }
    }
}

/// Reads a length-prefixed payload, rejecting oversized lengths before the
/// allocation happens.
async fn read_bounded<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: u32,
    max: u32,
    what: &'static str,
) -> Result<Vec<u8>, RfbError> {
    if len > max {
        return Err(RfbError::MessageTooLarge { what, len, max });
    }
    let len = usize::try_from(len).map_err(|_| RfbError::MessageTooLarge { what, len, max })?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

async fn read_client_message<R: AsyncRead + Unpin>(
    msg_type: u8,
    reader: &mut R,
) -> Result<ClientMessage, RfbError> {
    match msg_type {
        0 => {
            // SetPixelFormat (19 bytes after msg_type)
            let mut buf = [0u8; 19];
            reader.read_exact(&mut buf).await?;
            // buf[13] is red_shift, buf[15] is blue_shift
            Ok(ClientMessage::SetPixelFormat {
                bgra: buf[13] == 16 && buf[15] == 0,
            })
        }
        2 => {
            // SetEncodings
            let mut pad = [0u8; 1];
            reader.read_exact(&mut pad).await?;
            let count = reader.read_u16().await?;
            let enc_len = usize::from(count)
                .checked_mul(4)
                .ok_or_else(|| RfbError::Protocol("SetEncodings length overflow".to_string()))?;
            let mut enc_bytes = vec![0u8; enc_len];
            reader.read_exact(&mut enc_bytes).await?;
            let encodings = enc_bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| i32::from_be_bytes(*chunk))
                .collect();
            Ok(ClientMessage::SetEncodings(encodings))
        }
        3 => {
            // FramebufferUpdateRequest (incremental: u8, x: u16, y: u16, w: u16, h: u16)
            let mut req = [0u8; 9];
            reader.read_exact(&mut req).await?;
            Ok(ClientMessage::FramebufferUpdateRequest { full: req[0] == 0 })
        }
        4 => {
            // KeyEvent (down: u8, pad: 2, keysym: u32)
            let mut buf = [0u8; 7];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::Key {
                down: buf[0] != 0,
                keysym: u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]),
            })
        }
        5 => {
            // PointerEvent (button_mask: u8, x: u16, y: u16)
            let mut buf = [0u8; 5];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::Pointer {
                button_mask: buf[0],
                x: u16::from_be_bytes([buf[1], buf[2]]),
                y: u16::from_be_bytes([buf[3], buf[4]]),
            })
        }
        6 => {
            // ClientCutText: 3 bytes of padding then a bounded text payload.
            let mut pad = [0u8; 3];
            reader.read_exact(&mut pad).await?;
            let len = reader.read_u32().await?;
            let text = read_bounded(reader, len, MAX_CUT_TEXT_LEN, "ClientCutText").await?;
            Ok(ClientMessage::CutText(text))
        }
        150 => {
            // EnableContinuousUpdates (9 bytes)
            let mut buf = [0u8; 9];
            reader.read_exact(&mut buf).await?;
            Ok(ClientMessage::EnableContinuousUpdates)
        }
        251 => {
            // OrchardPane File Transfer Extension
            let len = reader.read_u32().await?;
            let payload = read_bounded(reader, len, MAX_FILE_CHUNK_LEN, "FileChunk").await?;
            match serde_json::from_slice::<WireChunk>(&payload) {
                Ok(chunk) => Ok(ClientMessage::FileChunk(chunk)),
                Err(_) => Ok(ClientMessage::Unknown),
            }
        }
        252 => {
            // OrchardWireControl Extension
            let len = reader.read_u32().await?;
            let payload =
                read_bounded(reader, len, MAX_WIRE_CONTROL_LEN, "OrchardWireControl").await?;
            match serde_json::from_slice::<OrchardWireControl>(&payload) {
                Ok(control) => Ok(ClientMessage::Control(control)),
                Err(_) => Ok(ClientMessage::Unknown),
            }
        }
        _ => Ok(ClientMessage::Unknown),
    }
}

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

/// Handle to a running RFB Host Server.
#[derive(Debug)]
pub struct HostServerHandle {
    pub bound_port: u16,
    pub guests: Arc<Mutex<HashMap<String, GuestInfo>>>,
    pub guest_kickers: Arc<Mutex<HashMap<String, Arc<Notify>>>>,
    pub clipboard_tx: broadcast::Sender<String>,
    pub control_tx: broadcast::Sender<OrchardWireControl>,
    pub audio_tx: broadcast::Sender<crate::AudioPacket>,
    pub latest_display_list: Arc<std::sync::RwLock<Option<OrchardWireControl>>>,
    shutdown_notify: Arc<Notify>,
}

impl HostServerHandle {
    /// Stop the server and close all guest sessions.
    pub fn stop(&self) {
        self.shutdown_notify.notify_waiters();
    }

    /// Kicks an active guest by ID and immediately triggers disconnection of their TCP socket.
    pub async fn kick_guest(&self, guest_id: &str) {
        self.guests.lock().await.remove(guest_id);
        if let Some(kick_notify) = self.guest_kickers.lock().await.remove(guest_id) {
            kick_notify.notify_waiters();
        }
    }

    pub fn broadcast_clipboard(&self, text: String) {
        if let Err(error) = self.clipboard_tx.send(text) {
            tracing::debug!(?error, "clipboard_tx.send failed");
        }
    }

    pub fn broadcast_control(&self, msg: OrchardWireControl) {
        if matches!(msg, OrchardWireControl::DisplayList { .. })
            && let Ok(mut guard) = self.latest_display_list.write()
        {
            *guard = Some(msg.clone());
        }
        if let Err(error) = self.control_tx.send(msg) {
            tracing::debug!(?error, "control_tx.send failed");
        }
    }

    pub fn broadcast_audio(&self, pkt: crate::AudioPacket) {
        if let Err(error) = self.audio_tx.send(pkt) {
            tracing::debug!(?error, "audio_tx.send failed");
        }
    }
}

static GUEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

/// Starts the RFB 3.8 host server listening for incoming VNC/Apple connections.
pub async fn start_rfb_server(
    config: HostConfig,
    frame_tx: broadcast::Sender<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_with_timeouts(
        config,
        frame_tx,
        guest_event_tx,
        HANDSHAKE_TIMEOUT,
        Some(DEFAULT_IDLE_TIMEOUT),
    )
    .await
}

/// Starts the RFB host server with explicit session deadlines.
///
/// `idle_timeout` closes a guest that sends no message for that long; pass
/// `None` to leave the session open indefinitely. The handshake timeout covers
/// the version, security and `ServerInit` exchange.
pub async fn start_rfb_server_with_timeouts(
    config: HostConfig,
    frame_tx: broadcast::Sender<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_impl(
        config,
        frame_tx,
        guest_event_tx,
        handshake_timeout,
        idle_timeout,
    )
    .await
}

/// Starts the RFB host server with shared (zero-copy per viewer) frames.
///
/// The broadcast channel clones a `SharedServerFrame` per guest, but that clone
/// only increments the pixel buffer's `Arc` reference count.
pub async fn start_rfb_server_shared(
    config: HostConfig,
    frame_tx: broadcast::Sender<SharedServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_shared_with_timeouts(
        config,
        frame_tx,
        guest_event_tx,
        HANDSHAKE_TIMEOUT,
        Some(DEFAULT_IDLE_TIMEOUT),
    )
    .await
}

/// Shared-frame variant of [`start_rfb_server_with_timeouts`].
pub async fn start_rfb_server_shared_with_timeouts(
    config: HostConfig,
    frame_tx: broadcast::Sender<SharedServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    start_rfb_server_impl(
        config,
        frame_tx,
        guest_event_tx,
        handshake_timeout,
        idle_timeout,
    )
    .await
}

async fn start_rfb_server_impl<F: FrameView>(
    config: HostConfig,
    frame_tx: broadcast::Sender<F>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    let mut bound_listener = None;
    let mut final_port = config.port;

    // Try target port and up to 10 fallback ports
    for p in config.port..=config.port + 10 {
        let addr = format!("{}:{}", config.bind_addr, p);
        if let Ok(listener) = TcpListener::bind(&addr).await {
            final_port = listener.local_addr().map_or(p, |a| a.port());
            tracing::info!(port = final_port, "RFB Host Server bound successfully");
            bound_listener = Some(listener);
            break;
        }
    }

    let listener = bound_listener.ok_or_else(|| {
        RfbError::Io(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            format!(
                "Failed to bind RFB server on ports {}-{}",
                config.port,
                config.port + 10
            ),
        ))
    })?;

    let shutdown_notify = Arc::new(Notify::new());
    let guests = Arc::new(Mutex::new(HashMap::new()));
    let guest_kickers = Arc::new(Mutex::new(HashMap::new()));
    let (clipboard_tx, _) = broadcast::channel::<String>(32);
    let (control_tx, _) = broadcast::channel::<OrchardWireControl>(32);
    let (audio_tx, _) = broadcast::channel::<crate::AudioPacket>(64);
    let latest_display_list = Arc::new(std::sync::RwLock::new(None));

    let handle = Arc::new(HostServerHandle {
        bound_port: final_port,
        guests: Arc::clone(&guests),
        guest_kickers: Arc::clone(&guest_kickers),
        clipboard_tx: clipboard_tx.clone(),
        control_tx: control_tx.clone(),
        audio_tx: audio_tx.clone(),
        latest_display_list: Arc::clone(&latest_display_list),
        shutdown_notify: Arc::clone(&shutdown_notify),
    });

    let config_arc = Arc::new(config);
    let shutdown_rx = Arc::clone(&shutdown_notify);
    let guests_arc = Arc::clone(&guests);
    let guest_kickers_arc = Arc::clone(&guest_kickers);
    let latest_display_list_server = Arc::clone(&latest_display_list);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shutdown_rx.notified() => {
                    tracing::info!("RFB Host Server shutting down");
                    break;
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, addr)) => {
                            let gid = format!("guest-{}", GUEST_COUNTER.fetch_add(1, Ordering::SeqCst));
                            tracing::info!(%gid, %addr, "Accepted incoming RFB client connection");

                            let cfg = Arc::clone(&config_arc);
                            let ev_tx = guest_event_tx.clone();
                            let f_rx = frame_tx.subscribe();
                            let clip_rx = clipboard_tx.subscribe();
                            let control_rx = control_tx.subscribe();
                            let audio_rx = audio_tx.subscribe();
                            let session_guests_map = Arc::clone(&guests_arc);
                            let session_kickers_map = Arc::clone(&guest_kickers_arc);
                            let session_guest_id = gid.clone();
                            let session_guest_addr = addr.to_string();
                            let kick_notify = Arc::new(Notify::new());
                            guest_kickers_arc.lock().await.insert(gid.clone(), Arc::clone(&kick_notify));
                            let shutdown_for_session = Arc::clone(&shutdown_rx);
                            let session_latest_display_list = Arc::clone(&latest_display_list_server);

                            tokio::spawn(async move {
                                if let Err(err) = handle_client_session(
                                    stream,
                                    &session_guest_id,
                                    cfg,
                                    f_rx,
                                    clip_rx,
                                    control_rx,
                                    audio_rx,
                                    ev_tx.clone(),
                                    Arc::clone(&session_guests_map),
                                    kick_notify,
                                    shutdown_for_session,
                                    session_latest_display_list,
                                    handshake_timeout,
                                    idle_timeout,
                                ).await {
                                    tracing::warn!(guest_id = %session_guest_id, "RFB guest session ended: {err}");
                                }

                                session_kickers_map.lock().await.remove(&session_guest_id);
                                session_guests_map.lock().await.remove(&session_guest_id);
                                if let Err(error) = ev_tx.send(GuestEvent::ClientDisconnected { guest_id: session_guest_id }).await {
                                    tracing::debug!(?error, "ev_tx.send failed");
                                }
                            });

                            let now_secs = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs();

                            guests_arc.lock().await.insert(
                                gid.clone(),
                                GuestInfo {
                                    id: gid.clone(),
                                    addr: session_guest_addr.clone(),
                                    connected_at_secs: now_secs,
                                    view_only: config_arc.default_view_only,
                                },
                            );

                            if let Err(error) = guest_event_tx.send(GuestEvent::ClientConnected {
                                guest_id: gid,
                                addr: session_guest_addr,
                            }).await {
                                tracing::debug!(?error, "guest_event_tx.send failed");
                            }
                        }
                        Err(err) => {
                            tracing::warn!("RFB accept error: {err}");
                            tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    });

    Ok(handle)
}

/// Performs the RFB 3.8 banner, security and `ServerInit` exchange.
async fn server_handshake<S>(stream: &mut S, config: &HostConfig) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    stream.write_all(b"RFB 003.008\n").await?;
    stream.flush().await?;

    let mut client_banner = [0u8; 12];
    stream.read_exact(&mut client_banner).await?;

    match &config.auth_mode {
        HostAuthMode::None => {
            // 1 security type offered: 1 (None)
            stream.write_all(&[1, 1]).await?;
            stream.flush().await?;

            let chosen_sec = stream.read_u8().await?;
            if chosen_sec != 1 {
                return Err(RfbError::AuthFailed(
                    "Client rejected security type None".to_string(),
                ));
            }

            // SecurityResult OK
            stream.write_all(&[0, 0, 0, 0]).await?;
            stream.flush().await?;
        }
        HostAuthMode::Pin(pin) | HostAuthMode::Password(pin) => {
            // 1 security type offered: 2 (VNC Auth)
            stream.write_all(&[1, 2]).await?;
            stream.flush().await?;

            let chosen_sec = stream.read_u8().await?;
            if chosen_sec != 2 {
                return Err(RfbError::AuthFailed("Client rejected VNC Auth".to_string()));
            }

            let mut challenge = [0u8; 16];
            rand::thread_rng().fill_bytes(&mut challenge);
            stream.write_all(&challenge).await?;
            stream.flush().await?;

            let mut response = [0u8; 16];
            stream.read_exact(&mut response).await?;

            let expected = compute_vnc_response(&challenge, pin)?;
            if response != expected {
                stream.write_all(&[0, 0, 0, 1]).await?; // Auth Failed
                let reason = b"Invalid PIN or password";
                stream
                    .write_all(
                        &u32::try_from(reason.len())
                            .unwrap_or(u32::MAX)
                            .to_be_bytes(),
                    )
                    .await?;
                stream.write_all(reason).await?;
                stream.flush().await?;
                return Err(RfbError::AuthFailed(
                    "Authentication PIN / password mismatch".to_string(),
                ));
            }

            stream.write_all(&[0, 0, 0, 0]).await?; // Auth OK
            stream.flush().await?;
        }
    }

    // ClientInit (shared flag)
    let _shared = stream.read_u8().await?;

    // ServerInit
    let name_bytes = config.name.as_bytes();
    let name_len = u32::try_from(name_bytes.len())
        .map_err(|_| RfbError::Protocol("desktop name exceeds u32".to_string()))?;
    let pf = PixelFormat::rgba32_little_endian();

    let mut init_buf = Vec::with_capacity(24 + name_bytes.len());
    init_buf.extend_from_slice(&config.width.to_be_bytes());
    init_buf.extend_from_slice(&config.height.to_be_bytes());
    init_buf.push(pf.bits_per_pixel);
    init_buf.push(pf.depth);
    init_buf.push(pf.big_endian_flag);
    init_buf.push(pf.true_colour_flag);
    init_buf.extend_from_slice(&pf.red_max.to_be_bytes());
    init_buf.extend_from_slice(&pf.green_max.to_be_bytes());
    init_buf.extend_from_slice(&pf.blue_max.to_be_bytes());
    init_buf.push(pf.red_shift);
    init_buf.push(pf.green_shift);
    init_buf.push(pf.blue_shift);
    init_buf.extend_from_slice(&[0, 0, 0]); // padding
    init_buf.extend_from_slice(&name_len.to_be_bytes());
    init_buf.extend_from_slice(name_bytes);

    stream.write_all(&init_buf).await?;
    stream.flush().await?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
async fn handle_client_session<S, F>(
    mut stream: S,
    guest_id: &str,
    config: Arc<HostConfig>,
    mut frame_rx: broadcast::Receiver<F>,
    mut clip_rx: broadcast::Receiver<String>,
    mut control_rx: broadcast::Receiver<OrchardWireControl>,
    mut audio_rx: broadcast::Receiver<crate::AudioPacket>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    guests: Arc<Mutex<HashMap<String, GuestInfo>>>,
    kick_notify: Arc<Notify>,
    shutdown_notify: Arc<Notify>,
    latest_display_list: Arc<std::sync::RwLock<Option<OrchardWireControl>>>,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: FrameView,
{
    tokio::time::timeout(handshake_timeout, server_handshake(&mut stream, &config))
        .await
        .map_err(|_| RfbError::HandshakeTimeout(handshake_timeout))??;

    let (mut reader, mut writer) = tokio::io::split(stream);
    let gid_str = guest_id.to_string();
    let gid_writer = gid_str.clone();

    let client_wants_bgra = Arc::new(AtomicBool::new(false));
    let supports_zrle = Arc::new(AtomicBool::new(false));
    let supports_continuous = Arc::new(AtomicBool::new(false));
    let force_full_frame = Arc::new(AtomicBool::new(true));
    let supports_cursor_pos = Arc::new(AtomicBool::new(false));
    let supports_orchard_stream = Arc::new(AtomicBool::new(false));
    let use_lz4 = Arc::new(AtomicBool::new(false));
    let supports_desktop_size = Arc::new(AtomicBool::new(false));

    let wants_bgra_reader = Arc::clone(&client_wants_bgra);
    let zrle_reader = Arc::clone(&supports_zrle);
    let continuous_reader = Arc::clone(&supports_continuous);
    let force_full_reader = Arc::clone(&force_full_frame);
    let cursor_pos_reader = Arc::clone(&supports_cursor_pos);
    let orchard_stream_reader = Arc::clone(&supports_orchard_stream);
    let use_lz4_reader = Arc::clone(&use_lz4);
    let desktop_size_reader = Arc::clone(&supports_desktop_size);

    let orchard_caps_notify = Arc::new(Notify::new());
    let orchard_caps_notify_reader = Arc::clone(&orchard_caps_notify);
    let orchard_caps_notify_writer = Arc::clone(&orchard_caps_notify);
    let latest_display_list_writer = Arc::clone(&latest_display_list);

    let (pong_tx, mut pong_rx) = mpsc::channel::<u64>(16);

    // Spawn reader task for client inputs (Pointer, Key, Encodings, FileChunk)
    let ev_tx = guest_event_tx.clone();
    let guests_perm = Arc::clone(&guests);
    let mut read_task = tokio::spawn(async move {
        loop {
            let read_message = async {
                let msg_type = reader.read_u8().await?;
                read_client_message(msg_type, &mut reader).await
            };
            let parsed = match idle_timeout {
                Some(limit) => {
                    if let Ok(result) = tokio::time::timeout(limit, read_message).await {
                        result
                    } else {
                        tracing::warn!(
                            guest_id = %gid_str,
                            timeout = ?limit,
                            "Closing idle RFB client"
                        );
                        return Err(RfbError::PeerTimeout(limit));
                    }
                }
                None => read_message.await,
            };
            let message = match parsed {
                Ok(message) => message,
                Err(RfbError::Io(err)) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!(
                        guest_id = %gid_str,
                        error = %err,
                        "Rejected RFB client message"
                    );
                    return Err(err);
                }
            };

            // One gate for every message type that can change host state. The
            // payload was already consumed by `read_client_message`, so the
            // stream stays aligned when a view-only guest sends it.
            let is_view_only = guests_perm
                .lock()
                .await
                .get(&gid_str)
                .is_some_and(|g| g.view_only);
            if is_view_only && message.requires_control() {
                tracing::debug!(
                    guest_id = %gid_str,
                    "Ignoring control message from view-only guest"
                );
                continue;
            }

            match message {
                ClientMessage::SetPixelFormat { bgra } => {
                    wants_bgra_reader.store(bgra, Ordering::SeqCst);
                }
                ClientMessage::SetEncodings(encodings) => {
                    for enc in encodings {
                        if enc == 16 {
                            zrle_reader.store(true, Ordering::SeqCst);
                        } else if enc == 150 {
                            continuous_reader.store(true, Ordering::SeqCst);
                        } else if enc == -232 {
                            cursor_pos_reader.store(true, Ordering::SeqCst);
                        } else if enc == -320 || enc == -319 {
                            if !orchard_stream_reader.swap(true, Ordering::SeqCst) {
                                orchard_caps_notify_reader.notify_one();
                            }
                        } else if enc == -223 {
                            desktop_size_reader.store(true, Ordering::SeqCst);
                        }
                    }
                }
                ClientMessage::FramebufferUpdateRequest { full } => {
                    if full {
                        force_full_reader.store(true, Ordering::SeqCst);
                    }
                }
                ClientMessage::Key { down, keysym } => {
                    if let Err(error) = ev_tx
                        .send(GuestEvent::Key {
                            guest_id: gid_str.clone(),
                            down,
                            keysym,
                        })
                        .await
                    {
                        tracing::debug!(?error, "ev_tx.send failed");
                    }
                }
                ClientMessage::Pointer { button_mask, x, y } => {
                    if let Err(error) = ev_tx
                        .send(GuestEvent::Pointer {
                            guest_id: gid_str.clone(),
                            button_mask,
                            x,
                            y,
                        })
                        .await
                    {
                        tracing::debug!(?error, "ev_tx.send failed");
                    }
                }
                ClientMessage::CutText(text_buf) => {
                    let text = String::from_utf8_lossy(&text_buf).to_string();
                    if let Err(error) = ev_tx
                        .send(GuestEvent::Clipboard {
                            guest_id: gid_str.clone(),
                            text,
                        })
                        .await
                    {
                        tracing::debug!(?error, "ev_tx.send failed");
                    }
                }
                ClientMessage::FileChunk(chunk) => {
                    if let Err(error) = ev_tx
                        .send(GuestEvent::FileChunk {
                            guest_id: gid_str.clone(),
                            transfer_id: chunk.transfer_id,
                            file_name: chunk.file_name,
                            offset: chunk.offset,
                            total_bytes: chunk.total_bytes,
                            data: chunk.data,
                            is_last: chunk.is_last,
                        })
                        .await
                    {
                        tracing::debug!(?error, "ev_tx.send failed");
                    }
                }
                ClientMessage::Control(control) => match control {
                    OrchardWireControl::Ping { timestamp_us } => {
                        // A hostile client can flood pings; drop the probe rather
                        // than block the read loop on a full pong channel.
                        if let Err(error) = pong_tx.try_send(timestamp_us) {
                            tracing::debug!(?error, "pong_tx.try_send failed");
                        }
                    }
                    OrchardWireControl::SetQualityMode { mode } => {
                        use_lz4_reader.store(mode == "HighFramerate", Ordering::SeqCst);
                        if let Err(error) = ev_tx
                            .send(GuestEvent::QualityModeChanged {
                                guest_id: gid_str.clone(),
                                mode,
                            })
                            .await
                        {
                            tracing::debug!(?error, "ev_tx.send failed");
                        }
                    }
                    OrchardWireControl::SwitchDisplay { display_id } => {
                        if let Err(error) = ev_tx
                            .send(GuestEvent::SwitchDisplay {
                                guest_id: gid_str.clone(),
                                display_id,
                            })
                            .await
                        {
                            tracing::debug!(?error, "ev_tx.send failed");
                        }
                    }
                    OrchardWireControl::Pong { .. } | OrchardWireControl::DisplayList { .. } => {}
                },
                ClientMessage::EnableContinuousUpdates | ClientMessage::Unknown => {}
            }
        }
    });

    let wants_bgra_writer = Arc::clone(&client_wants_bgra);
    let zrle_writer = Arc::clone(&supports_zrle);
    let force_full_writer = Arc::clone(&force_full_frame);
    let cursor_pos_writer = Arc::clone(&supports_cursor_pos);
    let orchard_stream_writer = Arc::clone(&supports_orchard_stream);
    let use_lz4_writer = Arc::clone(&use_lz4);
    let desktop_size_writer = Arc::clone(&supports_desktop_size);

    let session_w = config.width;
    let session_h = config.height;

    // Writer task streaming frames to client
    let mut write_task = tokio::spawn(async move {
        let mut zrle_compressor = flate2::Compress::new(flate2::Compression::default(), true);
        let mut last_cursor_pos: Option<(u16, u16)> = None;
        let mut last_frame_dim = (session_w, session_h);
        let mut prev_client_rgba = vec![0u8; (session_w as usize) * (session_h as usize) * 4];
        let mut last_sent_display_list: Option<OrchardWireControl> = None;

        loop {
            tokio::select! {
                () = orchard_caps_notify_writer.notified() => {
                    let cached = latest_display_list_writer.read().ok().and_then(|g| g.clone());
                    if let Some(ctrl) = cached
                        && last_sent_display_list.as_ref() != Some(&ctrl)
                    {
                        last_sent_display_list = Some(ctrl.clone());
                        if let Ok(json_bytes) = serde_json::to_vec(&ctrl) {
                            let Ok(len) = u32::try_from(json_bytes.len()) else {
                                break;
                            };
                            let mut ctrl_msg = Vec::with_capacity(5 + json_bytes.len());
                            ctrl_msg.push(252u8);
                            ctrl_msg.extend_from_slice(&len.to_be_bytes());
                            ctrl_msg.extend_from_slice(&json_bytes);
                            if writer.write_all(&ctrl_msg).await.is_err() || writer.flush().await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Some(timestamp_us) = pong_rx.recv() => {
                    if let Ok(pong_bytes) = serde_json::to_vec(&OrchardWireControl::Pong { timestamp_us }) {
                        let Ok(len) = u32::try_from(pong_bytes.len()) else {
                            break;
                        };
                        let mut pong_msg = Vec::with_capacity(5 + pong_bytes.len());
                        pong_msg.push(252u8);
                        pong_msg.extend_from_slice(&len.to_be_bytes());
                        pong_msg.extend_from_slice(&pong_bytes);
                        if writer.write_all(&pong_msg).await.is_err() || writer.flush().await.is_err() {
                            break;
                        }
                    }
                }
                clip_res = clip_rx.recv() => {
                    if let Ok(text) = clip_res {
                        let pkt = build_server_cut_text(&text);
                        if writer.write_all(&pkt).await.is_err() || writer.flush().await.is_err() {
                            break;
                        }
                    }
                }
                ctrl_res = control_rx.recv() => {
                    if let Ok(ctrl) = ctrl_res
                        && orchard_stream_writer.load(Ordering::Relaxed)
                    {
                        if matches!(ctrl, OrchardWireControl::DisplayList { .. }) {
                            if last_sent_display_list.as_ref() == Some(&ctrl) {
                                continue;
                            }
                            last_sent_display_list = Some(ctrl.clone());
                        }
                        if let Ok(json_bytes) = serde_json::to_vec(&ctrl) {
                            let Ok(len) = u32::try_from(json_bytes.len()) else {
                                break;
                            };
                            let mut ctrl_msg = Vec::with_capacity(5 + json_bytes.len());
                            ctrl_msg.push(252u8);
                            ctrl_msg.extend_from_slice(&len.to_be_bytes());
                            ctrl_msg.extend_from_slice(&json_bytes);
                            if writer.write_all(&ctrl_msg).await.is_err() || writer.flush().await.is_err() {
                                break;
                            }
                        }
                    }
                }
                audio_res = audio_rx.recv() => {
                    if let Ok(pkt) = audio_res
                        && orchard_stream_writer.load(Ordering::Relaxed)
                        && let Ok(json_bytes) = serde_json::to_vec(&pkt)
                    {
                        let Ok(len) = u32::try_from(json_bytes.len()) else {
                            break;
                        };
                        let mut audio_msg = Vec::with_capacity(5 + json_bytes.len());
                        audio_msg.push(253u8);
                        audio_msg.extend_from_slice(&len.to_be_bytes());
                        audio_msg.extend_from_slice(&json_bytes);
                        if writer.write_all(&audio_msg).await.is_err() || writer.flush().await.is_err() {
                            break;
                        }
                    }
                }
                res = frame_rx.recv() => {
                    let Ok(frame) = res else { break; };
                    let frame_width = frame.width();
                    let frame_height = frame.height();
                    let frame_cursor = frame.cursor_pos();

                    if (frame_width, frame_height) != last_frame_dim {
                        last_frame_dim = (frame_width, frame_height);
                        prev_client_rgba = vec![0u8; (frame_width as usize) * (frame_height as usize) * 4];
                        force_full_writer.store(true, Ordering::SeqCst);

                        if desktop_size_writer.load(Ordering::Relaxed) {
                            let mut ds_hdr = [0u8; 16];
                            ds_hdr[0] = 0; // msg_type = FramebufferUpdate
                            ds_hdr[1] = 0; // padding
                            ds_hdr[2..4].copy_from_slice(&1u16.to_be_bytes()); // rect_count = 1
                            ds_hdr[4..6].copy_from_slice(&0u16.to_be_bytes()); // x = 0
                            ds_hdr[6..8].copy_from_slice(&0u16.to_be_bytes()); // y = 0
                            ds_hdr[8..10].copy_from_slice(&frame_width.to_be_bytes()); // width
                            ds_hdr[10..12].copy_from_slice(&frame_height.to_be_bytes()); // height
                            ds_hdr[12..16].copy_from_slice(&(-223i32).to_be_bytes()); // DesktopSize pseudo-encoding
                            if writer.write_all(&ds_hdr).await.is_err() || writer.flush().await.is_err() {
                                break;
                            }
                        }
                    } else if prev_client_rgba.len() != (frame_width as usize) * (frame_height as usize) * 4 {
                        prev_client_rgba.resize((frame_width as usize) * (frame_height as usize) * 4, 0u8);
                    }

                    let send_full = force_full_writer.swap(false, Ordering::SeqCst);
                    let full_rect = [ServerRect {
                        x: 0,
                        y: 0,
                        width: frame_width,
                        height: frame_height,
                    }];
                    let rects_to_send: &[ServerRect] = if send_full {
                        &full_rect
                    } else {
                        frame.dirty_rects()
                    };

                    let has_cursor_support = cursor_pos_writer.load(Ordering::Relaxed);
                    let cursor_changed = frame_cursor.is_some() && frame_cursor != last_cursor_pos;
                    let send_cursor = has_cursor_support && cursor_changed;

                    if rects_to_send.is_empty() && !send_cursor {
                        if send_full {
                            force_full_writer.store(true, Ordering::SeqCst);
                        }
                        continue;
                    }

                    if frame.rgba().is_empty() && !rects_to_send.is_empty() {
                        if send_full {
                            force_full_writer.store(true, Ordering::SeqCst);
                        }
                        continue;
                    }

                    // FramebufferUpdate message (type 0, pad 0, rect_count: u16)
                    let total_rect_count = rects_to_send.len() + usize::from(send_cursor);
                    let Ok(rect_count) = u16::try_from(total_rect_count) else {
                        tracing::warn!(
                            count = total_rect_count,
                            "too many RFB rectangles in one update; dropping this frame"
                        );
                        continue;
                    };
                    let mut header = Vec::with_capacity(4);
                    header.push(0); // message-type = FramebufferUpdate
                    header.push(0); // padding
                    header.extend_from_slice(&rect_count.to_be_bytes());

                    if writer.write_all(&header).await.is_err() {
                        break;
                    }

                    if send_cursor
                        && let Some((cx, cy)) = frame_cursor
                    {
                        let mut cursor_hdr = [0u8; 12];
                        cursor_hdr[0..2].copy_from_slice(&cx.to_be_bytes());
                        cursor_hdr[2..4].copy_from_slice(&cy.to_be_bytes());
                        cursor_hdr[4..6].copy_from_slice(&0u16.to_be_bytes()); // width = 0
                        cursor_hdr[6..8].copy_from_slice(&0u16.to_be_bytes()); // height = 0
                        cursor_hdr[8..12].copy_from_slice(&(-232i32).to_be_bytes()); // CursorPos pseudo-encoding
                        if writer.write_all(&cursor_hdr).await.is_err() {
                            break;
                        }
                        last_cursor_pos = Some((cx, cy));
                    }

                    let use_orchard = orchard_stream_writer.load(Ordering::Relaxed);
                    let use_lz4 = use_lz4_writer.load(Ordering::Relaxed);
                    let use_zrle = zrle_writer.load(Ordering::Relaxed);
                    let swap_rb = wants_bgra_writer.load(Ordering::Relaxed);
                    let mut write_err = false;

                    for rect in rects_to_send {
                        let mut rect_hdr = [0u8; 12];
                        rect_hdr[0..2].copy_from_slice(&rect.x.to_be_bytes());
                        rect_hdr[2..4].copy_from_slice(&rect.y.to_be_bytes());
                        rect_hdr[4..6].copy_from_slice(&rect.width.to_be_bytes());
                        rect_hdr[6..8].copy_from_slice(&rect.height.to_be_bytes());

                        if use_orchard {
                            rect_hdr[8..12].copy_from_slice(&(-320i32).to_be_bytes());
                            match encode_orchard_xor_rect(
                                frame.rgba(),
                                &mut prev_client_rgba,
                                frame_width,
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                                use_lz4,
                                send_full,
                            ) {
                                Ok(encoded_payload) => {
                                    if writer.write_all(&rect_hdr).await.is_err() {
                                        write_err = true;
                                        break;
                                    }
                                    let Ok(plen) = u32::try_from(encoded_payload.len()) else {
                                        tracing::warn!(
                                            len = encoded_payload.len(),
                                            "encoded RFB rectangle exceeds u32; dropping frame"
                                        );
                                        write_err = true;
                                        break;
                                    };
                                    if writer.write_all(&plen.to_be_bytes()).await.is_err() {
                                        write_err = true;
                                        break;
                                    }
                                    if writer.write_all(&encoded_payload).await.is_err() {
                                        write_err = true;
                                        break;
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!("Failed to encode Orchard XOR rect: {e}");
                                    write_err = true;
                                    break;
                                }
                            }
                        } else if use_zrle {
                            rect_hdr[8..12].copy_from_slice(&16i32.to_be_bytes()); // Encoding 16 = ZRLE
                            match encode_zrle_rect_stream(
                                &mut zrle_compressor,
                                frame.rgba(),
                                frame_width,
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                            ) {
                                Ok(encoded_bytes) => {
                                    if writer.write_all(&rect_hdr).await.is_err() {
                                        write_err = true;
                                        break;
                                    }
                                    if writer.write_all(&encoded_bytes).await.is_err() {
                                        write_err = true;
                                        break;
                                    }
                                }
                                Err(e) => {
                                    tracing::warn!("Failed to encode ZRLE rect: {e}");
                                    write_err = true;
                                    break;
                                }
                            }
                        } else {
                            rect_hdr[8..12].copy_from_slice(&0i32.to_be_bytes()); // Encoding 0 = Raw
                            let encoded_pixels = encode_raw_rect_with_format(
                                frame.rgba(),
                                frame_width,
                                rect.x,
                                rect.y,
                                rect.width,
                                rect.height,
                                swap_rb,
                            );
                            if writer.write_all(&rect_hdr).await.is_err() {
                                write_err = true;
                                break;
                            }
                            if writer.write_all(&encoded_pixels).await.is_err() {
                                write_err = true;
                                break;
                            }
                        }
                    }

                    if write_err || writer.flush().await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    let session_result = tokio::select! {
        result = &mut read_task => match result {
            Ok(inner) => inner,
            Err(join_error) => Err(RfbError::Protocol(format!(
                "RFB reader task failed: {join_error}"
            ))),
        },
        result = &mut write_task => match result {
            Ok(()) => Ok(()),
            Err(join_error) => Err(RfbError::Protocol(format!(
                "RFB writer task failed: {join_error}"
            ))),
        },
        () = kick_notify.notified() => {
            tracing::info!(guest_id = %gid_writer, "Guest was kicked by host; terminating connection");
            Ok(())
        },
        () = shutdown_notify.notified() => {
            tracing::info!(guest_id = %gid_writer, "Server shutdown; terminating guest connection");
            Ok(())
        },
    };

    // Cancel the sibling task instead of detaching it. `abort` on a completed
    // JoinHandle is a no-op.
    read_task.abort();
    write_task.abort();

    tracing::info!(guest_id = %gid_writer, "Guest connection completed or disconnected");
    session_result
}

/// Hidden entry point for the `rfb_server_messages` fuzz target: runs one
/// complete server session over an arbitrary in-memory stream.
#[doc(hidden)]
pub async fn run_client_session_for_fuzz<S>(
    stream: S,
    config: HostConfig,
    handshake_timeout: std::time::Duration,
    idle_timeout: Option<std::time::Duration>,
) -> Result<(), RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (frame_tx, frame_rx) = broadcast::channel::<ServerFrame>(1);
    let (clipboard_tx, clip_rx) = broadcast::channel::<String>(1);
    let (control_tx, control_rx) = broadcast::channel::<OrchardWireControl>(1);
    let (audio_tx, audio_rx) = broadcast::channel::<crate::AudioPacket>(1);
    let (ev_tx, _events) = mpsc::channel(4);

    let guest_id = "fuzz-guest".to_string();
    let guests = Arc::new(Mutex::new(HashMap::new()));
    guests.lock().await.insert(
        guest_id.clone(),
        GuestInfo {
            id: guest_id.clone(),
            addr: "fuzz".to_string(),
            connected_at_secs: 0,
            view_only: config.default_view_only,
        },
    );
    let kick_notify = Arc::new(Notify::new());
    let shutdown_notify = Arc::new(Notify::new());
    let latest_display_list = Arc::new(std::sync::RwLock::new(None));

    // Keep every broadcast sender alive for the whole session: `recv()` would
    // otherwise report `Closed` immediately and end the writer task.
    let _keepalive = (frame_tx, clipboard_tx, control_tx, audio_tx);

    handle_client_session(
        stream,
        &guest_id,
        Arc::new(config),
        frame_rx,
        clip_rx,
        control_rx,
        audio_rx,
        ev_tx,
        guests,
        kick_notify,
        shutdown_notify,
        latest_display_list,
        handshake_timeout,
        idle_timeout,
    )
    .await
}

#[cfg(test)]
#[expect(clippy::manual_assert, reason = "test code may use unwrap")]
mod tests {
    use super::*;
    use tokio::net::TcpStream;

    #[test]
    fn test_encode_raw_rect_dimensions() {
        // 100 x 100 frame
        let rgba = vec![255u8; 100 * 100 * 4];
        let rect_bytes = encode_raw_rect(&rgba, 100, 10, 10, 20, 30);
        assert_eq!(rect_bytes.len(), 20 * 30 * 4);
    }

    #[test]
    fn test_encode_zrle_rect_compresses() {
        let rgba = vec![128u8; 64 * 64 * 4];
        let zrle_bytes = encode_zrle_rect(&rgba, 64, 0, 0, 64, 64).expect("zrle encode failed");
        // Prefix length (4 bytes) + compressed payload
        assert!(zrle_bytes.len() >= 4);
        let len = u32::from_be_bytes(zrle_bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(zrle_bytes.len() - 4, len);
        // Solid color 64x64 compresses to small payload (< 100 bytes)
        assert!(len < 100);
    }

    #[test]
    fn test_host_auth_mode_serialization() {
        let mode = HostAuthMode::Pin("123456".to_string());
        let json = serde_json::to_string(&mode).unwrap();
        let parsed: HostAuthMode = serde_json::from_str(&json).unwrap();
        assert_eq!(mode, parsed);
    }

    #[tokio::test]
    async fn test_zrle_encode_decode_multi_rect_roundtrip() {
        use crate::decoder::FrameDecoder;

        let width = 128u16;
        let height = 128u16;
        let mut decoder = FrameDecoder::new(width, height);

        // Frame with varying colors to test multi-tile, palette, and raw
        let mut frame_rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height as usize {
            for x in 0..width as usize {
                let idx = (y * (width as usize) + x) * 4;
                frame_rgba[idx] = (x * 2) as u8; // R
                frame_rgba[idx + 1] = (y * 2) as u8; // G
                frame_rgba[idx + 2] = 128; // B
                frame_rgba[idx + 3] = 255; // A
            }
        }

        let rects = vec![
            (0u16, 0u16, 64u16, 64u16),
            (64u16, 0u16, 64u16, 64u16),
            (0u16, 64u16, 128u16, 64u16),
        ];

        let mut compressor = flate2::Compress::new(flate2::Compression::default(), true);

        for (rx, ry, rw, rh) in rects {
            let encoded =
                encode_zrle_rect_stream(&mut compressor, &frame_rgba, width, rx, ry, rw, rh)
                    .expect("ZRLE stream encode failed");
            println!(
                "rect ({rx}, {ry}, {rw}, {rh}): encoded len = {}",
                encoded.len()
            );

            let mut cursor = std::io::Cursor::new(encoded);
            let update = match decoder
                .decode_rect(&mut cursor, rx, ry, rw, rh, 16)
                .await
                .expect("ZRLE stream decode failed")
                .expect("Expected DecodedUpdate")
            {
                crate::decoder::DecodedUpdate::Rect(r) => r,
                other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
            };

            assert_eq!(update.x, rx);
            assert_eq!(update.y, ry);
            assert_eq!(update.width, rw);
            assert_eq!(update.height, rh);

            // Verify decoded pixels match original frame_rgba
            let mut expected = Vec::with_capacity((rw as usize) * (rh as usize) * 4);
            for row in 0..rh as usize {
                let y = ry as usize + row;
                let start = (y * (width as usize) + rx as usize) * 4;
                let len = (rw as usize) * 4;
                expected.extend_from_slice(&frame_rgba[start..start + len]);
            }

            if update.rgba.len() != expected.len() {
                panic!(
                    "Length mismatch: got {}, expected {}",
                    update.rgba.len(),
                    expected.len()
                );
            }
            println!(
                "rect ({rx}, {ry}, {rw}, {rh}) pixel 0: got {:?}, exp {:?}",
                &update.rgba[0..4],
                &expected[0..4]
            );
            for (idx, (got, exp)) in update.rgba.iter().zip(&expected).enumerate() {
                if got != exp {
                    let pixel_idx = idx / 4;
                    let channel = match idx % 4 {
                        0 => "R",
                        1 => "G",
                        2 => "B",
                        3 => "A",
                        _ => "?",
                    };
                    panic!(
                        "Pixel mismatch at pixel {pixel_idx} channel {channel} (byte {idx}): got {got}, expected {exp}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn test_late_joiner_receives_initial_full_frame_when_stationary() {
        let (frame_tx, _) = broadcast::channel(16);
        let (guest_event_tx, _guest_event_rx) = mpsc::channel(16);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: HostAuthMode::None,
            name: "LateJoinerTest".to_string(),
            width: 800,
            height: 600,
            default_view_only: false,
        };

        let handle = start_rfb_server(config, frame_tx.clone(), guest_event_tx)
            .await
            .expect("server start failed");
        let port = handle.bound_port;

        let mut client_stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("client connect failed");

        // 1. Handshake
        let mut banner = [0u8; 12];
        client_stream.read_exact(&mut banner).await.unwrap();
        client_stream.write_all(b"RFB 003.008\n").await.unwrap();

        // 2. Security (None = 1)
        let _sec_count = client_stream.read_u8().await.unwrap();
        let _sec_type = client_stream.read_u8().await.unwrap();
        client_stream.write_u8(1).await.unwrap();
        client_stream.flush().await.unwrap();

        let mut sec_result = [0u8; 4];
        client_stream.read_exact(&mut sec_result).await.unwrap();
        assert_eq!(sec_result, [0, 0, 0, 0]);

        // 3. ClientInit (shared = 1)
        client_stream.write_u8(1).await.unwrap();

        // 4. ServerInit (24 bytes + name)
        let server_w = client_stream.read_u16().await.unwrap();
        let server_h = client_stream.read_u16().await.unwrap();
        assert_eq!((server_w, server_h), (800, 600));

        let mut pf_bytes = [0u8; 16];
        client_stream.read_exact(&mut pf_bytes).await.unwrap();
        let name_len = client_stream.read_u32().await.unwrap() as usize;
        let mut name_buf = vec![0u8; name_len];
        client_stream.read_exact(&mut name_buf).await.unwrap();

        // Broadcast a stationary frame with dirty_rects: vec![]
        let stationary_frame = ServerFrame {
            width: 800,
            height: 600,
            rgba: vec![100u8; 800 * 600 * 4],
            dirty_rects: Vec::new(),
            cursor_pos: None,
        };
        frame_tx.send(stationary_frame).unwrap();

        // Verify that the client receives FramebufferUpdate with 1 rectangle covering full screen (0, 0, 800, 600)
        let msg_type = client_stream.read_u8().await.unwrap();
        assert_eq!(msg_type, 0); // FramebufferUpdate
        let _pad = client_stream.read_u8().await.unwrap();
        let rect_count = client_stream.read_u16().await.unwrap();
        assert_eq!(rect_count, 1);

        let rx = client_stream.read_u16().await.unwrap();
        let ry = client_stream.read_u16().await.unwrap();
        let rw = client_stream.read_u16().await.unwrap();
        let rh = client_stream.read_u16().await.unwrap();
        assert_eq!((rx, ry, rw, rh), (0, 0, 800, 600));

        handle.stop();
    }

    #[tokio::test]
    async fn test_orchard_xor_zstd_encoding_320_multi_frame_roundtrip() {
        use crate::decoder::{DecodedUpdate, FrameDecoder};

        let width = 64u16;
        let height = 64u16;
        let total_pixels = (width as usize) * (height as usize);
        let total_bytes = total_pixels * 4;

        // Frame 1: Full tile with gradient pixels
        let mut frame1_rgba = vec![0u8; total_bytes];
        for i in 0..total_pixels {
            let off = i * 4;
            frame1_rgba[off] = (i % 256) as u8;
            frame1_rgba[off + 1] = ((i / 256) % 256) as u8;
            frame1_rgba[off + 2] = 200;
            frame1_rgba[off + 3] = 255;
        }

        let mut prev_client_rgba = vec![0u8; total_bytes];
        let payload1 = encode_orchard_xor_rect(
            &frame1_rgba,
            &mut prev_client_rgba,
            width,
            0,
            0,
            width,
            height,
            false,
            true,
        )
        .expect("Frame 1 Zstd encode failed");

        let mut wire1 = Vec::new();
        wire1.extend_from_slice(&(payload1.len() as u32).to_be_bytes());
        wire1.extend_from_slice(&payload1);

        let mut decoder = FrameDecoder::new(width, height);
        let update1 = decoder
            .decode_rect(&mut std::io::Cursor::new(&wire1), 0, 0, width, height, -320)
            .await
            .expect("decode rect failed")
            .expect("expected DecodedUpdate");

        match update1 {
            DecodedUpdate::Rect(r) => {
                assert_eq!(r.x, 0);
                assert_eq!(r.y, 0);
                assert_eq!(r.width, width);
                assert_eq!(r.height, height);
                assert_eq!(r.rgba, frame1_rgba);
            }
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        }

        // Frame 2: Sparse 10-pixel change
        let mut frame2_rgba = frame1_rgba.clone();
        for i in 0..10 {
            let off = i * 4;
            frame2_rgba[off] = 255;
            frame2_rgba[off + 1] = 0;
            frame2_rgba[off + 2] = 128;
            frame2_rgba[off + 3] = 255;
        }

        let payload2 = encode_orchard_xor_rect(
            &frame2_rgba,
            &mut prev_client_rgba,
            width,
            0,
            0,
            width,
            height,
            false,
            false,
        )
        .expect("Frame 2 Zstd encode failed");

        // Verify high compression ratio: payload2 should be < 150 bytes vs 16,384 raw bytes!
        assert!(
            payload2.len() < 150,
            "Frame 2 sparse delta payload should be < 150 bytes, got {}",
            payload2.len()
        );

        let mut wire2 = Vec::new();
        wire2.extend_from_slice(&(payload2.len() as u32).to_be_bytes());
        wire2.extend_from_slice(&payload2);

        let update2 = decoder
            .decode_rect(&mut std::io::Cursor::new(&wire2), 0, 0, width, height, -320)
            .await
            .expect("decode rect failed")
            .expect("expected DecodedUpdate");

        match update2 {
            DecodedUpdate::Rect(r) => {
                assert_eq!(r.rgba, frame2_rgba);
            }
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        }

        // Frame 3: Test LZ4 mode (use_lz4: true)
        let mut frame3_rgba = frame2_rgba.clone();
        for i in 10..20 {
            let off = i * 4;
            frame3_rgba[off] = 12;
            frame3_rgba[off + 1] = 34;
            frame3_rgba[off + 2] = 56;
            frame3_rgba[off + 3] = 255;
        }

        let payload3 = encode_orchard_xor_rect(
            &frame3_rgba,
            &mut prev_client_rgba,
            width,
            0,
            0,
            width,
            height,
            true,
            false,
        )
        .expect("Frame 3 LZ4 encode failed");

        let mut wire3 = Vec::new();
        wire3.extend_from_slice(&(payload3.len() as u32).to_be_bytes());
        wire3.extend_from_slice(&payload3);

        let update3 = decoder
            .decode_rect(&mut std::io::Cursor::new(&wire3), 0, 0, width, height, -320)
            .await
            .expect("decode rect failed")
            .expect("expected DecodedUpdate");

        match update3 {
            DecodedUpdate::Rect(r) => {
                assert_eq!(r.rgba, frame3_rgba);
            }
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_orchard_xor_zstd_keyframe_recovery_after_corrupted_canvas() {
        use crate::decoder::{DecodedUpdate, FrameDecoder};

        let width = 64u16;
        let height = 64u16;
        let total_bytes = (width as usize) * (height as usize) * 4;

        // Decoder starts with corrupted/glitched canvas data (e.g. 0xA5 noise)
        let mut decoder = FrameDecoder::new(width, height);
        decoder.canvas_rgba.fill(0xA5);

        // Clean frame on server
        let mut clean_frame = vec![0u8; total_bytes];
        for (i, byte) in clean_frame.iter_mut().enumerate() {
            *byte = ((i * 7 + 13) % 256) as u8;
        }

        let mut prev_client_rgba = vec![0u8; total_bytes];
        // Request keyframe (is_keyframe = true, e.g. send_full)
        let keyframe_payload = encode_orchard_xor_rect(
            &clean_frame,
            &mut prev_client_rgba,
            width,
            0,
            0,
            width,
            height,
            false,
            true,
        )
        .expect("Keyframe encode failed");

        // Verify keyframe flag (flags & 0x01 == 0)
        assert_eq!(
            keyframe_payload[0] & 0x01,
            0x00,
            "Keyframe must have is_xor_delta = false (flags & 0x01 == 0)"
        );

        let mut wire = Vec::new();
        wire.extend_from_slice(&(keyframe_payload.len() as u32).to_be_bytes());
        wire.extend_from_slice(&keyframe_payload);

        let update = decoder
            .decode_rect(&mut std::io::Cursor::new(&wire), 0, 0, width, height, -320)
            .await
            .expect("decode rect failed")
            .expect("expected DecodedUpdate");

        match update {
            DecodedUpdate::Rect(r) => {
                assert_eq!(r.rgba, clean_frame, "Decoded rect must match clean frame");
            }
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        }

        // Entire decoder canvas must be healed from 0xA5 garbage to clean_frame
        assert_eq!(
            decoder.canvas_rgba, clean_frame,
            "Canvas must be fully healed by keyframe"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn handshake_times_out() {
        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: HostAuthMode::None,
            name: "HandshakeTimeoutTest".to_string(),
            width: 64,
            height: 48,
            default_view_only: false,
        };
        let (_client, server) = tokio::io::duplex(1024);
        let task = tokio::spawn(run_client_session_for_fuzz(
            server,
            config,
            HANDSHAKE_TIMEOUT,
            None,
        ));

        // Let the session write its banner and block on the client banner.
        tokio::task::yield_now().await;
        tokio::time::advance(HANDSHAKE_TIMEOUT + std::time::Duration::from_millis(1)).await;

        let result = task.await.expect("session task panicked");
        assert!(
            matches!(result, Err(RfbError::HandshakeTimeout(_))),
            "expected HandshakeTimeout, got {result:?}"
        );
    }

    #[tokio::test]
    async fn read_bounded_rejects_four_gib_before_allocating() {
        let mut empty: &[u8] = &[];
        let err = read_bounded(&mut empty, u32::MAX, MAX_CUT_TEXT_LEN, "ClientCutText")
            .await
            .expect_err("4 GiB length must be rejected");
        match err {
            RfbError::MessageTooLarge { what, len, max } => {
                assert_eq!(what, "ClientCutText");
                assert_eq!(len, u32::MAX);
                assert_eq!(max, MAX_CUT_TEXT_LEN);
            }
            other => panic!("expected MessageTooLarge, got {other:?}"),
        }
    }

    #[test]
    fn view_only_gate_covers_every_state_changing_message() {
        assert!(
            ClientMessage::Key {
                down: true,
                keysym: 0x41
            }
            .requires_control()
        );
        assert!(
            ClientMessage::Pointer {
                button_mask: 1,
                x: 0,
                y: 0
            }
            .requires_control()
        );
        assert!(ClientMessage::CutText(Vec::new()).requires_control());
        assert!(
            ClientMessage::FileChunk(WireChunk {
                transfer_id: 1,
                file_name: "x".to_string(),
                offset: 0,
                total_bytes: 1,
                data: vec![1],
                is_last: true,
            })
            .requires_control()
        );
        assert!(
            ClientMessage::Control(OrchardWireControl::SetQualityMode {
                mode: "HighFramerate".to_string()
            })
            .requires_control()
        );
        assert!(
            ClientMessage::Control(OrchardWireControl::SwitchDisplay { display_id: 1 })
                .requires_control()
        );

        // Read-only / self-describing messages are not gated.
        assert!(!ClientMessage::EnableContinuousUpdates.requires_control());
        assert!(!ClientMessage::FramebufferUpdateRequest { full: true }.requires_control());
        assert!(
            !ClientMessage::Control(OrchardWireControl::Ping { timestamp_us: 0 })
                .requires_control()
        );
    }

    #[test]
    fn shared_frame_clone_does_not_copy_pixels() {
        let rgba: Arc<[u8]> = vec![7u8; 64 * 48 * 4].into();
        let frame = SharedServerFrame::new(
            64,
            48,
            Arc::clone(&rgba),
            vec![ServerRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }],
            Some((3, 4)),
        );
        let clone = frame.clone();
        assert!(Arc::ptr_eq(&frame.rgba, &clone.rgba));
        assert_eq!(clone.rgba.len(), 64 * 48 * 4);
        assert_eq!(clone.dirty_rects, frame.dirty_rects);
        assert_eq!(clone.cursor_pos, Some((3, 4)));
    }

    #[test]
    fn xor_rect_out_of_bounds_errors() {
        let frame = vec![7u8; 16 * 16 * 4];
        let mut prev = vec![0u8; 16 * 16 * 4];

        // Rect crosses the right edge: 14 + 4 > 16.
        let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 14, 14, 4, 4, false, true)
            .expect_err("rect past the right edge must be rejected");
        assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");

        // Rect crosses the bottom edge: 14 + 4 > 16.
        let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 0, 14, 4, 4, false, true)
            .expect_err("rect past the bottom edge must be rejected");
        assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");

        // Rect wider than the whole frame.
        let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 0, 0, 17, 4, false, true)
            .expect_err("oversized rect must be rejected");
        assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn test_zrle_palette_boundary_encodes_and_roundtrips() {
        use crate::decoder::{DecodedUpdate, FrameDecoder};

        let width = 64u16;
        let height = 64u16;
        for colors in [16usize, 17] {
            let mut frame = vec![0u8; (width as usize) * (height as usize) * 4];
            for y in 0..usize::from(height) {
                for x in 0..usize::from(width) {
                    let index = (x + y * usize::from(width)) % colors;
                    let off = (y * usize::from(width) + x) * 4;
                    frame[off] = (index * 13) as u8;
                    frame[off + 1] = (index * 7) as u8;
                    frame[off + 2] = (index * 3) as u8;
                    frame[off + 3] = 255;
                }
            }

            let encoded =
                encode_zrle_rect(&frame, width, 0, 0, width, height).expect("ZRLE encode failed");
            let mut decoder = FrameDecoder::new(width, height);
            let update = decoder
                .decode_rect(&mut std::io::Cursor::new(encoded), 0, 0, width, height, 16)
                .await
                .expect("ZRLE decode failed")
                .expect("expected rect");
            match update {
                DecodedUpdate::Rect(rect) => assert_eq!(
                    rect.rgba, frame,
                    "palette boundary roundtrip failed for {colors} colours"
                ),
                other => panic!("expected rect, got {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn test_server_cut_text_roundtrip() {
        use crate::decoder::FrameDecoder;
        use crate::{CountingReader, RfbReader, ServerEvent};
        use tokio::io::AsyncWriteExt;

        let sample_text = "OrchardPane clipboard host-to-guest sync 🚀";
        let cut_pkt = build_server_cut_text(sample_text);
        assert_eq!(cut_pkt[0], 3, "Message type must be 3 (ServerCutText)");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (server_stream, _) = listener.accept().await.unwrap();
        let (read_half, _write_half) = server_stream.into_split();
        let mut rfb_reader = RfbReader {
            reader: CountingReader::new(read_half),
            decoder: FrameDecoder::new(64, 64),
        };

        client.write_all(&cut_pkt).await.unwrap();
        client.flush().await.unwrap();

        let event = rfb_reader.read_next_event().await.expect("read_next_event");
        match event {
            ServerEvent::RemoteClipboard(text) => {
                assert_eq!(text, sample_text);
            }
            other => panic!("Expected ServerEvent::RemoteClipboard, got {other:?}"),
        }
    }
}
