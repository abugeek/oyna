//! OrchardPane RFB 3.8 + Apple Screen Sharing (`RFB 003.889`) Protocol Engine.

pub mod auth;
pub mod decoder;
pub mod encodings;
pub mod server;

pub use server::{
    encode_raw_rect, encode_zrle_rect, start_rfb_server, GuestEvent, GuestInfo, HostAuthMode,
    HostConfig, HostServerHandle, ServerFrame, ServerRect,
};

use bytes::{BufMut, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;

use crate::auth::{authenticate_apple_ard, authenticate_vnc_des};
use crate::decoder::{DecodedUpdate, FrameDecoder};
use crate::encodings::{Encoding, PixelFormat};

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
    let mut total_size = 8usize;
    for r in rects {
        total_size += 8 + r.rgba.len();
    }
    let mut out = Vec::with_capacity(total_size);
    out.extend_from_slice(&frame_w.to_le_bytes());
    out.extend_from_slice(&frame_h.to_le_bytes());
    out.extend_from_slice(&(rects.len() as u16).to_le_bytes());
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

#[derive(Debug, Clone)]
pub enum ServerEvent {
    FrameUpdates(Vec<DecodedUpdate>),
    RemoteClipboard(String),
    ContinuousUpdatesEnded,
    Bell,
}

#[derive(Debug)]
pub struct RfbWriter {
    writer: OwnedWriteHalf,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug)]
pub struct RfbReader {
    reader: OwnedReadHalf,
    pub decoder: FrameDecoder,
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
        let reason_len = stream.read_u32().await? as usize;
        let mut reason = vec![0u8; reason_len.min(4096)];
        stream.read_exact(&mut reason).await?;
        return Err(RfbError::AuthFailed(
            String::from_utf8_lossy(&reason).to_string(),
        ));
    }
    let mut sec_types = vec![0u8; count as usize];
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
            &mut stream,
            creds.username.as_deref().unwrap_or(""),
            &creds.password,
        )
        .await?;
    } else if sec_types.contains(&2) {
        stream.write_u8(2).await?;
        stream.flush().await?;
        authenticate_vnc_des(&mut stream, &creds.password).await?;
    } else if sec_types.contains(&1) {
        stream.write_u8(1).await?;
        stream.flush().await?;
    } else {
        return Err(RfbError::UnsupportedSecurity(sec_types));
    }

    let sec_result = stream.read_u32().await?;
    if sec_result != 0 {
        let reason_len = stream.read_u32().await.unwrap_or(0) as usize;
        let mut reason = vec![0u8; reason_len.min(4096)];
        let _ = stream.read_exact(&mut reason).await;
        return Err(RfbError::AuthFailed(
            String::from_utf8_lossy(&reason).to_string(),
        ));
    }

    stream.write_u8(1).await?;
    stream.flush().await?;

    let width = stream.read_u16().await?;
    let height = stream.read_u16().await?;
    let mut pf_buf = [0u8; 16];
    stream.read_exact(&mut pf_buf).await?;
    let name_len = stream.read_u32().await? as usize;
    let mut name_buf = vec![0u8; name_len.min(1024)];
    stream.read_exact(&mut name_buf).await?;
    let desktop_name = String::from_utf8_lossy(&name_buf).to_string();

    let (reader_half, writer_half) = stream.into_split();
    let mut writer = RfbWriter {
        writer: writer_half,
        width,
        height,
    };

    writer
        .set_pixel_format(&PixelFormat::bgra32_little_endian())
        .await?;
    writer
        .set_encodings(&[
            Encoding::Zrle,
            Encoding::Zlib,
            Encoding::CopyRect,
            Encoding::Raw,
            Encoding::CursorPos,
            Encoding::RichCursor,
            Encoding::DesktopSize,
            Encoding::ExtendedDesktopSize,
            Encoding::ContinuousUpdates,
        ])
        .await?;
    writer.request_framebuffer_update(false).await?;
    writer
        .enable_continuous_updates(true, 0, 0, width, height)
        .await?;

    let reader = RfbReader {
        reader: reader_half,
        decoder: FrameDecoder::new(width, height),
    };

    Ok((
        ServerInit {
            width,
            height,
            desktop_name,
            is_apple_server,
        },
        reader,
        writer,
    ))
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
        let mut buf = BytesMut::with_capacity(4 + encodings.len() * 4);
        buf.put_u8(2);
        buf.put_u8(0);
        buf.put_u16(encodings.len() as u16);
        for enc in encodings {
            buf.put_i32(enc.code());
        }
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }

    pub async fn request_framebuffer_update(&mut self, incremental: bool) -> Result<(), RfbError> {
        let mut buf = [0u8; 10];
        buf[0] = 3;
        buf[1] = u8::from(incremental);
        buf[6..8].copy_from_slice(&self.width.to_be_bytes());
        buf[8..10].copy_from_slice(&self.height.to_be_bytes());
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
        let mut buf = BytesMut::with_capacity(8 + bytes.len());
        buf.put_u8(6);
        buf.put_bytes(0, 3);
        buf.put_u32(bytes.len() as u32);
        buf.put_slice(bytes);
        self.writer.write_all(&buf).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

impl RfbReader {
    pub async fn read_next_event(&mut self) -> Result<ServerEvent, RfbError> {
        let msg_type = self.reader.read_u8().await?;
        match msg_type {
            0 => {
                let _pad = self.reader.read_u8().await?;
                let rect_count = self.reader.read_u16().await?;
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
                let _pad = self.reader.read_u8().await?;
                let _first = self.reader.read_u16().await?;
                let num = self.reader.read_u16().await?;
                let mut discard = vec![0u8; (num as usize) * 6];
                self.reader.read_exact(&mut discard).await?;
                Ok(ServerEvent::FrameUpdates(vec![]))
            }
            2 => Ok(ServerEvent::Bell),
            3 => {
                let mut pad = [0u8; 3];
                self.reader.read_exact(&mut pad).await?;
                let len = self.reader.read_u32().await? as usize;
                let mut text = vec![0u8; len.min(1_048_576)];
                self.reader.read_exact(&mut text).await?;
                Ok(ServerEvent::RemoteClipboard(
                    String::from_utf8_lossy(&text).to_string(),
                ))
            }
            150 => Ok(ServerEvent::ContinuousUpdatesEnded),
            _ => Ok(ServerEvent::FrameUpdates(vec![])),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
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
}
