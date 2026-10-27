//! OrchardPane RFB 3.8 + Apple Screen Sharing (`RFB 003.889`) Protocol Engine.

#![cfg_attr(
    test,
    expect(
        clippy::indexing_slicing,
        clippy::cast_possible_truncation,
        reason = "tests index fixed-size fixtures and use small literal casts"
    )
)]

pub mod auth;
pub mod decoder;
pub mod encodings;
pub mod geometry;
pub mod limits;
pub mod server;

pub use server::{
    GuestEvent, GuestInfo, HostAuthMode, HostConfig, HostServerHandle, ServerFrame, ServerRect,
    SharedServerFrame, build_server_cut_text, encode_orchard_xor_rect, encode_raw_rect,
    encode_zrle_rect, start_rfb_server, start_rfb_server_shared,
    start_rfb_server_shared_with_timeouts, start_rfb_server_with_timeouts,
};

use bytes::{BufMut, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};

use crate::auth::{authenticate_apple_ard, authenticate_vnc_des};
use crate::decoder::{DecodedUpdate, FrameDecoder, validate_framebuffer_size};
use crate::encodings::{Encoding, PixelFormat};
use crate::limits::{
    HANDSHAKE_TIMEOUT, MAX_CUT_TEXT_LEN, MAX_DESKTOP_NAME_LEN, MAX_REASON_LEN, MAX_WIRE_CONTROL_LEN,
};

#[derive(Debug, Error)]
pub enum RfbError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid RFB server banner: {0}")]
    InvalidBanner(String),
    #[error("Unsupported security types offered by server: {0:?}")]
    UnsupportedSecurity(Vec<u8>),
    #[error("Authentication failed: {0}")]
    AuthFailed(String),
    #[error("Decoder error: {0}")]
    Decode(String),
    #[error("Protocol error: {0}")]
    Protocol(String),
    #[error("RFB message too large: {what} length {len} exceeds the limit of {max} bytes")]
    MessageTooLarge {
        what: &'static str,
        len: u32,
        max: u32,
    },
    #[error("RFB rectangle out of bounds: {0}")]
    RectOutOfBounds(String),
    #[error("RFB handshake timed out after {0:?}")]
    HandshakeTimeout(std::time::Duration),
    #[error("RFB peer was idle for longer than {0:?}")]
    PeerTimeout(std::time::Duration),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub username: Option<String>,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInit {
    pub width: u16,
    pub height: u16,
    pub desktop_name: String,
    pub is_apple_server: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirtyRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
}

/// Serializes a batch of dirty rectangles into the compact binary wire format:
/// Header (8 bytes):
///   0..2: u16 (LE) frame_width
///   2..4: u16 (LE) frame_height
///   4..6: u16 (LE) rect_count
///   6..8: u16 (LE) flags
/// Per rect:
///   +0..2: u16 (LE) x
///   +2..4: u16 (LE) y
///   +4..6: u16 (LE) w
///   +6..8: u16 (LE) h
///   +8..8+(w*h*4): [u8] rgba
pub fn pack_binary_frame_batch(frame_w: u16, frame_h: u16, rects: &[DirtyRect]) -> Vec<u8> {
    // The wire rect-count is u16; drop any excess rather than truncating the
    // count and desynchronising the packed payload.
    let rects = rects.get(..usize::from(u16::MAX)).unwrap_or(rects);
    let mut total_size = 8usize;
    for r in rects {
        total_size += 8 + r.rgba.len();
    }
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&frame_w.to_le_bytes());
    out.extend_from_slice(&frame_h.to_le_bytes());
    out.extend_from_slice(&u16::try_from(rects.len()).unwrap_or(u16::MAX).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // flags

    for r in rects {
        out.extend_from_slice(&r.x.to_le_bytes());
        out.extend_from_slice(&r.y.to_le_bytes());
        out.extend_from_slice(&r.width.to_le_bytes());
        out.extend_from_slice(&r.height.to_le_bytes());
        out.extend_from_slice(&r.rgba);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireDisplayInfo {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrchardWireControl {
    Ping {
        timestamp_us: u64,
    },
    Pong {
        timestamp_us: u64,
    },
    SetQualityMode {
        mode: String,
    },
    DisplayList {
        active_display_id: u32,
        displays: Vec<WireDisplayInfo>,
    },
    SwitchDisplay {
        display_id: u32,
    },
}

/// Real-time desktop audio frame payload (msg_type 253).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioPacket {
    pub sample_rate: u32,
    pub channels: u8,
    /// 16-bit signed PCM samples (little-endian)
    pub pcm_i16_le: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum ServerEvent {
    FrameUpdates(Vec<DecodedUpdate>),
    RemoteClipboard(String),
    ContinuousUpdatesEnded,
    Bell,
    Pong {
        timestamp_us: u64,
    },
    OrchardControl(OrchardWireControl),
    Audio(AudioPacket),
    /// A valid message that carries no client-visible payload.
    Ignored,
}

#[derive(Debug)]
pub struct RfbWriter {
    writer: OwnedWriteHalf,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug)]
pub struct RfbReader {
    reader: CountingReader,
    pub decoder: FrameDecoder,
}

/// Wraps the read half of the socket and counts every byte received so the UI
/// can report true wire bandwidth (the decoded-pixel throughput is a separate,
/// much larger number and must not be presented as network usage).
#[derive(Debug)]
pub(crate) struct CountingReader {
    inner: OwnedReadHalf,
    bytes_read: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl CountingReader {
    pub(crate) fn new(inner: OwnedReadHalf) -> Self {
        Self {
            inner,
            bytes_read: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
}

impl AsyncRead for CountingReader {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let poll = std::pin::Pin::new(&mut this.inner).poll_read(cx, buf);
        if let std::task::Poll::Ready(Ok(())) = &poll {
            let received = buf.filled().len().saturating_sub(before);
            this.bytes_read
                .fetch_add(received as u64, std::sync::atomic::Ordering::Relaxed);
        }
        poll
    }
}

pub async fn connect_split(
    host: &str,
    port: u16,
    creds: &Credentials,
) -> Result<(ServerInit, RfbReader, RfbWriter), RfbError> {
    let addr = format!("{host}:{port}");
    let mut stream = TcpStream::connect(&addr).await?;
    stream.set_nodelay(true)?;

    let local_ip = stream.local_addr()?.ip();
    let peer_ip = stream.peer_addr()?.ip();
    if local_ip == peer_ip {
        return Err(RfbError::AuthFailed(format!(
            "Self-connection blocked: stream connected to local interface ({peer_ip}) to prevent mirror recursion loop"
        )));
    }

    let init = tokio::time::timeout(HANDSHAKE_TIMEOUT, client_handshake(&mut stream, creds))
        .await
        .map_err(|_| RfbError::HandshakeTimeout(HANDSHAKE_TIMEOUT))??;
    let width = init.width;
    let height = init.height;
    let is_apple_server = init.is_apple_server;

    let (reader_half, writer_half) = stream.into_split();
    let mut writer = RfbWriter {
        writer: writer_half,
        width,
        height,
    };

    writer
        .set_pixel_format(&PixelFormat::bgra32_little_endian())
        .await?;
    let encodings = if init.desktop_name.contains("OrchardPane") {
        let mut encodings = vec![
            Encoding::OrchardXorZstd,
            Encoding::Zrle,
            Encoding::Zlib,
            Encoding::CopyRect,
            Encoding::Raw,
        ];
        encodings.extend_from_slice(&pseudo_encodings());
        encodings
    } else if is_apple_server {
        apple_encodings(false)
    } else {
        let mut encodings = vec![
            Encoding::Zrle,
            Encoding::Zlib,
            Encoding::CopyRect,
            Encoding::Raw,
        ];
        encodings.extend_from_slice(&pseudo_encodings());
        encodings
    };
    writer.set_encodings(&encodings).await?;
    writer.request_framebuffer_update(false).await?;
    if is_apple_server {
        writer
            .send_auto_framebuffer_update(0, 0, width, height)
            .await?;
    }

    let reader = RfbReader {
        reader: CountingReader::new(reader_half),
        decoder: FrameDecoder::new(width, height),
    };

    Ok((init, reader, writer))
}

/// Reads a length-prefixed UTF-8 string from a semi-trusted server.
///
/// At most `max` bytes are kept; any excess is read and discarded so the
/// following RFB message stays aligned. The returned string is truncated to
/// `max` bytes rather than failing the whole connection.
async fn read_len_prefixed_string<R: AsyncRead + Unpin>(
    reader: &mut R,
    len: u32,
    max: u32,
    what: &'static str,
) -> Result<String, RfbError> {
    let keep = len.min(max);
    let keep_len = usize::try_from(keep)
        .map_err(|_| RfbError::Protocol(format!("{what} length {keep} does not fit in usize")))?;
    let mut buf = vec![0u8; keep_len];
    reader.read_exact(&mut buf).await?;

    let excess = u64::from(len - keep);
    if excess > 0 {
        tracing::warn!(
            what,
            len,
            max,
            excess,
            "Truncating oversized server string and discarding the excess"
        );
        let copied =
            tokio::io::copy(&mut (&mut *reader).take(excess), &mut tokio::io::sink()).await?;
        if copied != excess {
            return Err(RfbError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                format!("{what} ended after {copied} of {excess} excess bytes"),
            )));
        }
    }

    Ok(String::from_utf8_lossy(&buf).to_string())
}

/// Performs the viewer side of the RFB 3.8 banner, security and `ServerInit`
/// exchange.
async fn client_handshake<S>(stream: &mut S, creds: &Credentials) -> Result<ServerInit, RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut banner = [0u8; 12];
    stream.read_exact(&mut banner).await?;
    let banner_str = String::from_utf8_lossy(&banner).to_string();
    if !banner_str.starts_with("RFB ") {
        return Err(RfbError::InvalidBanner(banner_str));
    }
    let is_apple_server = banner_str.contains("003.889");

    stream.write_all(b"RFB 003.008\n").await?;
    stream.flush().await?;

    let count = stream.read_u8().await?;
    if count == 0 {
        let reason_len = stream.read_u32().await?;
        let reason =
            read_len_prefixed_string(stream, reason_len, MAX_REASON_LEN, "server reason").await?;
        return Err(RfbError::AuthFailed(reason));
    }
    let mut sec_types = vec![0u8; usize::from(count)];
    stream.read_exact(&mut sec_types).await?;

    if sec_types.contains(&30)
        && creds
            .username
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
    {
        stream.write_u8(30).await?;
        stream.flush().await?;
        authenticate_apple_ard(
            stream,
            creds.username.as_deref().unwrap_or(""),
            &creds.password,
        )
        .await?;
    } else if sec_types.contains(&2) {
        stream.write_u8(2).await?;
        stream.flush().await?;
        authenticate_vnc_des(stream, &creds.password).await?;
    } else if sec_types.contains(&1) {
        stream.write_u8(1).await?;
        stream.flush().await?;
    } else {
        return Err(RfbError::UnsupportedSecurity(sec_types));
    }

    let sec_result = stream.read_u32().await?;
    if sec_result != 0 {
        let reason_len = stream.read_u32().await.unwrap_or(0);
        let reason = read_len_prefixed_string(
            stream,
            reason_len,
            MAX_REASON_LEN,
            "server auth failure reason",
        )
        .await?;
        return Err(RfbError::AuthFailed(reason));
    }

    stream.write_u8(1).await?;
    stream.flush().await?;

    let width = stream.read_u16().await?;
    let height = stream.read_u16().await?;
    let mut pf_buf = [0u8; 16];
    stream.read_exact(&mut pf_buf).await?;
    let name_len = stream.read_u32().await?;
    let desktop_name =
        read_len_prefixed_string(stream, name_len, MAX_DESKTOP_NAME_LEN, "desktop name").await?;
    validate_framebuffer_size(width, height)?;

    Ok(ServerInit {
        width,
        height,
        desktop_name,
        is_apple_server,
    })
}

/// Hidden entry point for the `rfb_handshake` fuzz target.
#[doc(hidden)]
pub async fn fuzz_client_handshake<S>(
    stream: S,
    creds: &Credentials,
    timeout: std::time::Duration,
) -> Result<ServerInit, RfbError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = stream;
    tokio::time::timeout(timeout, client_handshake(&mut stream, creds))
        .await
        .map_err(|_| RfbError::HandshakeTimeout(timeout))?
}

/// Pseudo-encodings advertised in every session so cursor and resize events
/// are delivered as rectangles.
pub const fn pseudo_encodings() -> [Encoding; 4] {
    [
        Encoding::CursorPos,
        Encoding::RichCursor,
        Encoding::DesktopSize,
        Encoding::ExtendedDesktopSize,
    ]
}

/// Encodings advertised to an Apple Screen Sharing host, including the pseudo
/// encodings every session needs.
///
/// Apple's own client never uses ZRLE: its quality tiers advertise zlib plus
/// the still-image codecs (0x3e8/0x3e9/0x3ea) or the DCT codec 0x3f3. With
/// ZRLE in the list the server picks ZRLE, its slowest encoder, so it is
/// deliberately omitted here. 0x3ea is the 16-bit-per-pixel "High Quality"
/// codec over the shared zlib pipeline (roughly 2-6x less wire traffic than
/// ZRLE at the same resolution); 0x06 is the lossless 32-bit zlib
/// pass-through tier selected by `lossless`. Both are decoded by this crate.
pub fn apple_encodings(lossless: bool) -> Vec<Encoding> {
    let mut encodings = if lossless {
        vec![Encoding::Zlib, Encoding::CopyRect, Encoding::Raw]
    } else {
        vec![
            Encoding::AppleRgb565,
            Encoding::Zlib,
            Encoding::CopyRect,
            Encoding::Raw,
        ]
    };
    encodings.extend_from_slice(&pseudo_encodings());
    encodings
}

impl RfbWriter {
    pub async fn set_pixel_format(&mut self, pf: &PixelFormat) -> Result<(), RfbError> {
        let mut buf = BytesMut::with_capacity(20);
        buf.put_u8(0);
        buf.put_bytes(0, 3);
        pf.write_to(&mut buf);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn set_encodings(&mut self, encodings: &[Encoding]) -> Result<(), RfbError> {
        let count = encodings.len().min(usize::from(u16::MAX));
        let mut buf = BytesMut::with_capacity(4 + count * 4);
        buf.put_u8(2);
        buf.put_u8(0);
        buf.put_u16(u16::try_from(count).unwrap_or(u16::MAX));
        for enc in encodings.iter().take(count) {
            buf.put_i32(enc.code());
        }
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    /// Arms Apple's server-driven framebuffer streaming (`AutoFrameBufferUpdate`,
    /// private message `0x09`, 16 bytes).
    ///
    /// Reverse-engineering of `screensharingd` (`HandleAutoFrameBufferUpdateMessage`
    /// at `0x100038dec..0x100038e44`) revealed that bytes `4..8` (`viewer + 0x30`)
    /// represent the minimum push interval (`autoUpdateInterval`), NOT a screen ID:
    /// - `0xffff_ffff` (`-1`) sets `viewer->autoUpdateEnabled` (`viewer + 0x2c`) = `0`
    ///   (`cmn w8, #0x1; cset w8, ne`), which disables server-driven push!
    /// - `0x0000_0000` (`0`) sets `viewer->autoUpdateEnabled = 1` with zero push
    ///   delay (`cbz w20, 0x1000252dc` in `0x100025278`), causing `ScreenChangeCR`
    ///   (`0x1000055d4`) to signal `gSendFrameBufferSemaphore` immediately on every
    ///   macOS screen change.
    pub async fn send_auto_framebuffer_update(
        &mut self,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
    ) -> Result<(), RfbError> {
        let mut buf = [0u8; 16];
        buf[0] = 0x09;
        buf[1] = 0;
        buf[2..4].copy_from_slice(&1u16.to_be_bytes());
        buf[4..8].copy_from_slice(&0u32.to_be_bytes());
        buf[8..10].copy_from_slice(&x.to_be_bytes());
        buf[10..12].copy_from_slice(&y.to_be_bytes());
        buf[12..14].copy_from_slice(&w.to_be_bytes());
        buf[14..16].copy_from_slice(&h.to_be_bytes());
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn request_framebuffer_update(&mut self, incremental: bool) -> Result<(), RfbError> {
        self.request_framebuffer_update_rect(incremental, 0, 0, self.width, self.height)
            .await
    }

    pub async fn request_framebuffer_update_rect(
        &mut self,
        incremental: bool,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
    ) -> Result<(), RfbError> {
        let mut buf = [0u8; 10];
        buf[0] = 3;
        buf[1] = u8::from(incremental);
        buf[2..4].copy_from_slice(&x.to_be_bytes());
        buf[4..6].copy_from_slice(&y.to_be_bytes());
        buf[6..8].copy_from_slice(&w.to_be_bytes());
        buf[8..10].copy_from_slice(&h.to_be_bytes());
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn enable_continuous_updates(
        &mut self,
        enable: bool,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
    ) -> Result<(), RfbError> {
        let mut buf = [0u8; 10];
        buf[0] = 150;
        buf[1] = u8::from(enable);
        buf[2..4].copy_from_slice(&x.to_be_bytes());
        buf[4..6].copy_from_slice(&y.to_be_bytes());
        buf[6..8].copy_from_slice(&w.to_be_bytes());
        buf[8..10].copy_from_slice(&h.to_be_bytes());
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_key_event(&mut self, down: bool, keysym: u32) -> Result<(), RfbError> {
        let mut buf = [0u8; 8];
        buf[0] = 4;
        buf[1] = u8::from(down);
        buf[4..8].copy_from_slice(&keysym.to_be_bytes());
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_pointer_event(
        &mut self,
        button_mask: u8,
        x: u16,
        y: u16,
    ) -> Result<(), RfbError> {
        let mut buf = [0u8; 6];
        buf[0] = 5;
        buf[1] = button_mask;
        buf[2..4].copy_from_slice(&x.to_be_bytes());
        buf[4..6].copy_from_slice(&y.to_be_bytes());
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_client_cut_text(&mut self, text: &str) -> Result<(), RfbError> {
        let bytes = text.as_bytes();
        let len = u32::try_from(bytes.len()).map_err(|_| {
            RfbError::Protocol(format!("ClientCutText length {} exceeds u32", bytes.len()))
        })?;
        let mut buf = BytesMut::with_capacity(8 + bytes.len());
        buf.put_u8(6);
        buf.put_bytes(0, 3);
        buf.put_u32(len);
        buf.put_slice(bytes);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_file_chunk(&mut self, payload: &[u8]) -> Result<(), RfbError> {
        let len = u32::try_from(payload.len()).map_err(|_| {
            RfbError::Protocol(format!("FileChunk length {} exceeds u32", payload.len()))
        })?;
        let mut buf = BytesMut::with_capacity(5 + payload.len());
        buf.put_u8(251); // RFB Extension 251 for OrchardPane file transfer
        buf.put_u32(len);
        buf.put_slice(payload);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_orchard_control(
        &mut self,
        ctrl: &OrchardWireControl,
    ) -> Result<(), RfbError> {
        let json_bytes = serde_json::to_vec(ctrl).map_err(|e| {
            RfbError::Protocol(format!("Failed to serialize OrchardWireControl: {e}"))
        })?;
        let len = u32::try_from(json_bytes.len()).map_err(|_| {
            RfbError::Protocol(format!(
                "OrchardWireControl length {} exceeds u32",
                json_bytes.len()
            ))
        })?;
        let mut buf = BytesMut::with_capacity(5 + json_bytes.len());
        buf.put_u8(252);
        buf.put_u32(len);
        buf.put_slice(&json_bytes);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn send_audio_packet(&mut self, pkt: &AudioPacket) -> Result<(), RfbError> {
        let json_bytes = serde_json::to_vec(pkt)
            .map_err(|e| RfbError::Protocol(format!("Failed to serialize AudioPacket: {e}")))?;
        let len = u32::try_from(json_bytes.len()).map_err(|_| {
            RfbError::Protocol(format!(
                "AudioPacket length {} exceeds u32",
                json_bytes.len()
            ))
        })?;
        let mut buf = BytesMut::with_capacity(5 + json_bytes.len());
        buf.put_u8(253);
        buf.put_u32(len);
        buf.put_slice(&json_bytes);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

async fn read_message_payload<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    len: usize,
    max_len: usize,
    label: &str,
) -> Result<Vec<u8>, RfbError> {
    if len > max_len {
        return Err(RfbError::Protocol(format!(
            "{label} payload length {len} exceeds the limit of {max_len} bytes"
        )));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(buf)
}

impl RfbReader {
    /// Total bytes received on the socket since the connection was established.
    pub fn wire_bytes(&self) -> u64 {
        self.reader
            .bytes_read
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub async fn read_next_event(&mut self) -> Result<ServerEvent, RfbError> {
        self.read_next_event_pipelined(|| {}).await
    }

    /// Reads the next RFB server event, invoking `on_frame_header` as soon as
    /// a `FramebufferUpdate` (`msg_type == 0`) header is read from the socket
    /// (before decompressing the rectangle payloads).
    ///
    /// Since `screensharingd` clears `viewer->updateRequested` (`0x1000241d4`)
    /// before writing the `FramebufferUpdate` header to TCP, firing the next
    /// incremental request upon receiving the header overlaps network RTT with
    /// client-side decompression and eliminates inter-frame server idle sleeps.
    pub async fn read_next_event_pipelined<F: FnOnce()>(
        &mut self,
        on_frame_header: F,
    ) -> Result<ServerEvent, RfbError> {
        let msg_type = self.reader.read_u8().await?;
        match msg_type {
            0 => {
                let _pad = self.reader.read_u8().await?;
                let rect_count = self.reader.read_u16().await?;
                on_frame_header();
                let mut updates = Vec::with_capacity(rect_count as usize);
                for _ in 0..rect_count {
                    let x = self.reader.read_u16().await?;
                    let y = self.reader.read_u16().await?;
                    let w = self.reader.read_u16().await?;
                    let h = self.reader.read_u16().await?;
                    let enc = self.reader.read_i32().await?;
                    if let Some(upd) = self
                        .decoder
                        .decode_rect(&mut self.reader, x, y, w, h, enc)
                        .await?
                    {
                        updates.push(upd);
                    }
                }
                Ok(ServerEvent::FrameUpdates(updates))
            }
            1 => {
                // SetColourMapEntries: consume the message so the stream stays
                // aligned. True-colour servers never send this, but it is not a
                // framebuffer update and must not drive the request pipeline.
                let _pad = self.reader.read_u8().await?;
                let _first = self.reader.read_u16().await?;
                let num = self.reader.read_u16().await?;
                let colors_len = (num as usize)
                    .checked_mul(6)
                    .ok_or_else(|| RfbError::Protocol("Colour map length overflow".to_string()))?;
                let mut discard = vec![0u8; colors_len];
                self.reader.read_exact(&mut discard).await?;
                Ok(ServerEvent::Ignored)
            }
            2 => Ok(ServerEvent::Bell),
            3 => {
                let mut pad = [0u8; 3];
                self.reader.read_exact(&mut pad).await?;
                let len = self.reader.read_u32().await? as usize;
                let text = read_message_payload(
                    &mut self.reader,
                    len,
                    usize::try_from(MAX_CUT_TEXT_LEN).unwrap_or(usize::MAX),
                    "Clipboard",
                )
                .await?;
                Ok(ServerEvent::RemoteClipboard(
                    String::from_utf8_lossy(&text).to_string(),
                ))
            }
            150 => Ok(ServerEvent::ContinuousUpdatesEnded),
            252 => {
                let len = self.reader.read_u32().await? as usize;
                let buf = read_message_payload(
                    &mut self.reader,
                    len,
                    usize::try_from(MAX_WIRE_CONTROL_LEN).unwrap_or(usize::MAX),
                    "Orchard control",
                )
                .await?;
                if let Ok(ctrl) = serde_json::from_slice::<OrchardWireControl>(&buf) {
                    match ctrl {
                        OrchardWireControl::Pong { timestamp_us } => {
                            Ok(ServerEvent::Pong { timestamp_us })
                        }
                        other => Ok(ServerEvent::OrchardControl(other)),
                    }
                } else {
                    tracing::warn!("Ignoring malformed OrchardPane control payload");
                    Ok(ServerEvent::Ignored)
                }
            }
            253 => {
                let len = self.reader.read_u32().await? as usize;
                let buf =
                    read_message_payload(&mut self.reader, len, 4 * 1024 * 1024, "Audio").await?;
                if let Ok(pkt) = serde_json::from_slice::<AudioPacket>(&buf) {
                    Ok(ServerEvent::Audio(pkt))
                } else {
                    tracing::warn!("Ignoring malformed audio payload");
                    Ok(ServerEvent::Ignored)
                }
            }
            other => Err(RfbError::Protocol(format!(
                "Unsupported RFB server message type {other}"
            ))),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod lib_tests {
    use super::*;

    #[test]
    fn test_pack_binary_frame_batch_layout() {
        let rects = vec![
            DirtyRect {
                x: 10,
                y: 20,
                width: 2,
                height: 1,
                rgba: vec![1, 2, 3, 4, 5, 6, 7, 8],
            },
            DirtyRect {
                x: 30,
                y: 40,
                width: 1,
                height: 1,
                rgba: vec![9, 10, 11, 12],
            },
        ];
        let packed = pack_binary_frame_batch(1920, 1080, &rects);
        // Header: 8 bytes
        assert_eq!(&packed[0..2], &1920u16.to_le_bytes());
        assert_eq!(&packed[2..4], &1080u16.to_le_bytes());
        assert_eq!(&packed[4..6], &2u16.to_le_bytes());
        assert_eq!(&packed[6..8], &0u16.to_le_bytes());

        // Rect 0: 8 bytes metadata + 8 bytes rgba = 16 bytes (offset 8..24)
        assert_eq!(&packed[8..10], &10u16.to_le_bytes());
        assert_eq!(&packed[10..12], &20u16.to_le_bytes());
        assert_eq!(&packed[12..14], &2u16.to_le_bytes());
        assert_eq!(&packed[14..16], &1u16.to_le_bytes());
        assert_eq!(&packed[16..24], &[1, 2, 3, 4, 5, 6, 7, 8]);

        // Rect 1: 8 bytes metadata + 4 bytes rgba = 12 bytes (offset 24..36)
        assert_eq!(&packed[24..26], &30u16.to_le_bytes());
        assert_eq!(&packed[26..28], &40u16.to_le_bytes());
        assert_eq!(&packed[28..30], &1u16.to_le_bytes());
        assert_eq!(&packed[30..32], &1u16.to_le_bytes());
        assert_eq!(&packed[32..36], &[9, 10, 11, 12]);
        assert_eq!(packed.len(), 36);
    }

    #[test]
    fn test_apple_encoding_tiers_keep_pseudo_encodings() {
        let fast = apple_encodings(false);
        assert_eq!(fast[0], Encoding::AppleRgb565);
        assert!(fast.contains(&Encoding::Zlib));
        assert!(!fast.contains(&Encoding::Zrle));
        assert_eq!(&fast[fast.len() - 4..], &pseudo_encodings());

        let lossless = apple_encodings(true);
        assert_eq!(lossless[0], Encoding::Zlib);
        assert!(!lossless.contains(&Encoding::AppleRgb565));
        assert_eq!(&lossless[lossless.len() - 4..], &pseudo_encodings());
    }

    #[tokio::test]
    async fn test_auto_framebuffer_update_wire_layout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).await.unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let (_read_half, write_half) = client.into_split();
        let mut writer = RfbWriter {
            writer: write_half,
            width: 1920,
            height: 1080,
        };

        writer
            .send_auto_framebuffer_update(0, 0, 1920, 1080)
            .await
            .unwrap();

        let mut buf = [0u8; 16];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(buf[0], 0x09);
        assert_eq!(buf[1], 0);
        assert_eq!(&buf[2..4], &1u16.to_be_bytes());
        assert_eq!(&buf[4..8], &0u32.to_be_bytes());
        assert_eq!(&buf[8..12], &[0, 0, 0, 0]);
        assert_eq!(&buf[12..16], &[0x07, 0x80, 0x04, 0x38]);
    }

    #[tokio::test]
    async fn client_reason_read_consumes_excess() {
        let len = MAX_REASON_LEN + 10;
        let mut wire = Vec::new();
        wire.extend(std::iter::repeat_n(b'R', usize::try_from(len).unwrap()));
        wire.push(0xAA); // first byte of the next protocol message

        let mut cursor = std::io::Cursor::new(wire);
        let reason = read_len_prefixed_string(&mut cursor, len, MAX_REASON_LEN, "reason")
            .await
            .expect("reason read failed");
        assert_eq!(reason.len(), usize::try_from(MAX_REASON_LEN).unwrap());

        let mut next = [0u8; 1];
        cursor.read_exact(&mut next).await.unwrap();
        assert_eq!(next[0], 0xAA, "excess bytes must not stay in the stream");
    }

    #[tokio::test]
    async fn client_desktop_name_read_consumes_excess() {
        let len = MAX_DESKTOP_NAME_LEN + 5;
        let mut wire = Vec::new();
        wire.extend(std::iter::repeat_n(b'N', usize::try_from(len).unwrap()));
        wire.push(0xBB);

        let mut cursor = std::io::Cursor::new(wire);
        let name = read_len_prefixed_string(&mut cursor, len, MAX_DESKTOP_NAME_LEN, "desktop name")
            .await
            .expect("name read failed");
        assert_eq!(name.len(), usize::try_from(MAX_DESKTOP_NAME_LEN).unwrap());

        let mut next = [0u8; 1];
        cursor.read_exact(&mut next).await.unwrap();
        assert_eq!(next[0], 0xBB, "excess bytes must not stay in the stream");
    }

    #[tokio::test]
    async fn client_payload_over_limit_is_rejected() {
        let mut cursor = std::io::Cursor::new(Vec::<u8>::new());
        let err = read_message_payload(&mut cursor, usize::MAX, 1024, "Clipboard")
            .await
            .expect_err("oversized payload must be rejected");
        assert!(matches!(err, RfbError::Protocol(_)), "got {err:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn client_handshake_times_out() {
        let (_peer, client) = tokio::io::duplex(1024);
        let task = tokio::spawn(async move {
            let creds = Credentials {
                username: None,
                password: String::new(),
            };
            fuzz_client_handshake(client, &creds, HANDSHAKE_TIMEOUT).await
        });

        tokio::task::yield_now().await;
        tokio::time::advance(HANDSHAKE_TIMEOUT + std::time::Duration::from_millis(1)).await;

        let result = task.await.expect("handshake task panicked");
        assert!(
            matches!(result, Err(RfbError::HandshakeTimeout(_))),
            "expected HandshakeTimeout, got {result:?}"
        );
    }

    #[tokio::test]
    async fn test_audio_packet_binary_framing_roundtrip() {
        let pkt = AudioPacket {
            sample_rate: 48000,
            channels: 2,
            pcm_i16_le: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        let json_bytes = serde_json::to_vec(&pkt).unwrap();
        let mut wire = Vec::new();
        wire.push(253u8);
        wire.extend_from_slice(&(json_bytes.len() as u32).to_be_bytes());
        wire.extend_from_slice(&json_bytes);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (server_stream, _) = listener.accept().await.unwrap();
        let (read_half, _write_half) = server_stream.into_split();
        let mut rfb_reader = RfbReader {
            reader: CountingReader::new(read_half),
            decoder: FrameDecoder::new(100, 100),
        };

        client.write_all(&wire).await.unwrap();
        client.flush().await.unwrap();

        let event = rfb_reader.read_next_event().await.unwrap();
        match event {
            ServerEvent::Audio(received) => {
                assert_eq!(received.sample_rate, 48000);
                assert_eq!(received.channels, 2);
                assert_eq!(received.pcm_i16_le, vec![1, 2, 3, 4, 5, 6, 7, 8]);
            }
            other => panic!("Expected ServerEvent::Audio, got {other:?}"),
        }
    }
}
