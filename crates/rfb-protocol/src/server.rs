//! High-Performance RFB 3.8 Server Engine
//!
//! Provides TCP listener hosting, VNC challenge-response / PIN authentication,
//! multi-client frame broadcasting with continuous updates and ZRLE/Raw rectangle encoding.

use std::collections::HashMap;
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

use flate2::write::ZlibEncoder;
use flate2::Compression;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, Mutex, Notify};

use crate::auth::compute_vnc_response;
use crate::encodings::PixelFormat;
use crate::RfbError;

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
}

/// A frame broadcast from the screen capturer to all active RFB clients.
#[derive(Debug, Clone)]
pub struct ServerFrame {
    pub width: u16,
    pub height: u16,
    pub rgba: Vec<u8>,
    pub dirty_rects: Vec<ServerRect>,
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
}

/// Active guest session details.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestInfo {
    pub id: String,
    pub addr: String,
    pub connected_at_secs: u64,
    pub view_only: bool,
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
    let mut out = Vec::with_capacity((rw as usize) * (rh as usize) * 4);
    let fw = frame_width as usize;

    for row in 0..(rh as usize) {
        let y = (ry as usize) + row;
        let start = (y * fw + (rx as usize)) * 4;
        let len = (rw as usize) * 4;
        if start + len <= frame_rgba.len() {
            out.extend_from_slice(&frame_rgba[start..start + len]);
        }
    }

    out
}

/// Encodes a rectangular region using standard RFB ZRLE (Encoding 16).
///
/// Divides the rectangle into 64x64 tiles, applies tile encoding (solid, palette, or raw),
/// and compresses the tile stream with zlib deflation prefixed with a 4-byte big-endian length.
pub fn encode_zrle_rect(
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

            // Collect unique 24-bit CPIXELs in tile
            let mut unique_colors: Vec<[u8; 3]> = Vec::new();
            let mut is_solid = true;
            let mut first_color = None;

            for r in 0..th {
                let py = (ry as usize) + tile_y + r;
                let px_start = (rx as usize) + tile_x;
                let row_start = (py * fw + px_start) * 4;

                for c in 0..tw {
                    let off = row_start + c * 4;
                    if off + 3 <= frame_rgba.len() {
                        let cpix = [frame_rgba[off], frame_rgba[off + 1], frame_rgba[off + 2]];
                        match first_color {
                            None => first_color = Some(cpix),
                            Some(first) => {
                                if first != cpix {
                                    is_solid = false;
                                }
                            }
                        }
                        if !unique_colors.contains(&cpix) && unique_colors.len() <= 16 {
                            unique_colors.push(cpix);
                        }
                    }
                }
            }

            if is_solid {
                if let Some(col) = first_color {
                    // Subencoding 1 = Solid tile: 1 byte subencoding + 3 bytes CPIXEL
                    uncompressed.push(1);
                    uncompressed.extend_from_slice(&col);
                } else {
                    uncompressed.push(0);
                }
            } else if unique_colors.len() >= 2 && unique_colors.len() <= 16 {
                // Subencoding 2..=16 = Packed palette
                let p_size = unique_colors.len() as u8;
                uncompressed.push(p_size);
                for col in &unique_colors {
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
                            [frame_rgba[off], frame_rgba[off + 1], frame_rgba[off + 2]]
                        } else {
                            [0, 0, 0]
                        };
                        let idx = unique_colors.iter().position(|&x| x == cpix).unwrap_or(0) as u8;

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
                // Subencoding 0 = Raw tile: 1 byte subencoding + (tw * th * 3) bytes
                uncompressed.push(0);
                for r in 0..th {
                    let py = (ry as usize) + tile_y + r;
                    let px_start = (rx as usize) + tile_x;
                    let row_start = (py * fw + px_start) * 4;

                    for c in 0..tw {
                        let off = row_start + c * 4;
                        if off + 3 <= frame_rgba.len() {
                            uncompressed.push(frame_rgba[off]);
                            uncompressed.push(frame_rgba[off + 1]);
                            uncompressed.push(frame_rgba[off + 2]);
                        } else {
                            uncompressed.extend_from_slice(&[0, 0, 0]);
                        }
                    }
                }
            }
        }
    }

    // Compress with zlib
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(&uncompressed)
        .map_err(|e| RfbError::Decode(format!("ZRLE zlib deflate failed: {e}")))?;
    let compressed = encoder
        .finish()
        .map_err(|e| RfbError::Decode(format!("ZRLE zlib finish failed: {e}")))?;

    let mut output = Vec::with_capacity(4 + compressed.len());
    output.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    output.extend_from_slice(&compressed);

    Ok(output)
}

/// Handle to a running RFB Host Server.
#[derive(Debug)]
pub struct HostServerHandle {
    pub bound_port: u16,
    pub guests: Arc<Mutex<HashMap<String, GuestInfo>>>,
    shutdown_notify: Arc<Notify>,
}

impl HostServerHandle {
    /// Stop the server and close all guest sessions.
    pub fn stop(&self) {
        self.shutdown_notify.notify_waiters();
    }
}

static GUEST_COUNTER: AtomicUsize = AtomicUsize::new(1);

/// Starts the RFB 3.8 host server listening for incoming VNC/Apple connections.
pub async fn start_rfb_server(
    config: HostConfig,
    frame_tx: broadcast::Sender<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
) -> Result<Arc<HostServerHandle>, RfbError> {
    let mut bound_listener = None;
    let mut final_port = config.port;

    // Try target port and up to 10 fallback ports
    for p in config.port..=config.port + 10 {
        let addr = format!("{}:{}", config.bind_addr, p);
        if let Ok(listener) = TcpListener::bind(&addr).await {
            tracing::info!(port = p, "RFB Host Server bound successfully");
            bound_listener = Some(listener);
            final_port = p;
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

    let handle = Arc::new(HostServerHandle {
        bound_port: final_port,
        guests: Arc::clone(&guests),
        shutdown_notify: Arc::clone(&shutdown_notify),
    });

    let config_arc = Arc::new(config);
    let shutdown_rx = Arc::clone(&shutdown_notify);
    let guests_arc = Arc::clone(&guests);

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
                            let session_guests_map = Arc::clone(&guests_arc);
                            let session_guest_id = gid.clone();
                            let session_guest_addr = addr.to_string();

                            tokio::spawn(async move {
                                if let Err(err) = handle_client_session(
                                    stream,
                                    addr,
                                    &session_guest_id,
                                    cfg,
                                    f_rx,
                                    ev_tx.clone(),
                                    Arc::clone(&session_guests_map),
                                ).await {
                                    tracing::warn!(guest_id = %session_guest_id, "RFB guest session ended: {err}");
                                }

                                session_guests_map.lock().await.remove(&session_guest_id);
                                let _ = ev_tx.send(GuestEvent::ClientDisconnected { guest_id: session_guest_id }).await;
                            });

                            guests_arc.lock().await.insert(
                                gid.clone(),
                                GuestInfo {
                                    id: gid.clone(),
                                    addr: session_guest_addr.clone(),
                                    connected_at_secs: Instant::now().elapsed().as_secs(),
                                    view_only: false,
                                },
                            );

                            let _ = guest_event_tx.send(GuestEvent::ClientConnected {
                                guest_id: gid,
                                addr: session_guest_addr,
                            }).await;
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

async fn handle_client_session(
    mut stream: TcpStream,
    _addr: SocketAddr,
    guest_id: &str,
    config: Arc<HostConfig>,
    mut frame_rx: broadcast::Receiver<ServerFrame>,
    guest_event_tx: mpsc::Sender<GuestEvent>,
    guests: Arc<Mutex<HashMap<String, GuestInfo>>>,
) -> Result<(), RfbError> {
    // 1. Handshake banner
    stream.write_all(b"RFB 003.008\n").await?;
    stream.flush().await?;

    let mut client_banner = [0u8; 12];
    stream.read_exact(&mut client_banner).await?;

    // 2. Security handshake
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
                    .write_all(&(reason.len() as u32).to_be_bytes())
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

    // 3. ClientInit (shared flag)
    let _shared = stream.read_u8().await?;

    // 4. ServerInit
    let name_bytes = config.name.as_bytes();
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
    init_buf.extend_from_slice(&(name_bytes.len() as u32).to_be_bytes());
    init_buf.extend_from_slice(name_bytes);

    stream.write_all(&init_buf).await?;
    stream.flush().await?;

    let (mut reader, mut writer) = stream.into_split();
    let gid_str = guest_id.to_string();
    let gid_writer = gid_str.clone();

    // Spawn reader task for client inputs (Pointer, Key, Encodings)
    let ev_tx = guest_event_tx.clone();
    let guests_perm = Arc::clone(&guests);
    let read_task = tokio::spawn(async move {
        while let Ok(msg_type) = reader.read_u8().await {
            match msg_type {
                0 => {
                    // SetPixelFormat (19 bytes)
                    let mut buf = [0u8; 19];
                    if reader.read_exact(&mut buf).await.is_err() {
                        break;
                    }
                }
                2 => {
                    // SetEncodings
                    let Ok(_pad) = reader.read_u8().await else {
                        break;
                    };
                    let Ok(count) = reader.read_u16().await else {
                        break;
                    };
                    let mut enc_bytes = vec![0u8; (count as usize) * 4];
                    if reader.read_exact(&mut enc_bytes).await.is_err() {
                        break;
                    }
                }
                3 => {
                    // FramebufferUpdateRequest
                    let mut req = [0u8; 9];
                    if reader.read_exact(&mut req).await.is_err() {
                        break;
                    }
                }
                4 => {
                    // KeyEvent (down: u8, pad: 2, keysym: u32)
                    let Ok(down_val) = reader.read_u8().await else {
                        break;
                    };
                    let down = down_val != 0;
                    let mut pad = [0u8; 2];
                    if reader.read_exact(&mut pad).await.is_err() {
                        break;
                    }
                    let Ok(keysym) = reader.read_u32().await else {
                        break;
                    };

                    let is_view_only = guests_perm
                        .lock()
                        .await
                        .get(&gid_str)
                        .is_some_and(|g| g.view_only);

                    if !is_view_only {
                        let _ = ev_tx
                            .send(GuestEvent::Key {
                                guest_id: gid_str.clone(),
                                down,
                                keysym,
                            })
                            .await;
                    }
                }
                5 => {
                    // PointerEvent (button_mask: u8, x: u16, y: u16)
                    let Ok(button_mask) = reader.read_u8().await else {
                        break;
                    };
                    let Ok(x) = reader.read_u16().await else {
                        break;
                    };
                    let Ok(y) = reader.read_u16().await else {
                        break;
                    };

                    let is_view_only = guests_perm
                        .lock()
                        .await
                        .get(&gid_str)
                        .is_some_and(|g| g.view_only);

                    if !is_view_only {
                        let _ = ev_tx
                            .send(GuestEvent::Pointer {
                                guest_id: gid_str.clone(),
                                button_mask,
                                x,
                                y,
                            })
                            .await;
                    }
                }
                6 => {
                    // ClientCutText
                    let mut pad = [0u8; 3];
                    if reader.read_exact(&mut pad).await.is_err() {
                        break;
                    }
                    let Ok(len) = reader.read_u32().await else {
                        break;
                    };
                    let mut text_buf = vec![0u8; len as usize];
                    if reader.read_exact(&mut text_buf).await.is_err() {
                        break;
                    }
                }
                _ => {}
            }
        }
    });

    // Writer task streaming frames to client
    let write_task = tokio::spawn(async move {
        while let Ok(frame) = frame_rx.recv().await {
            if frame.dirty_rects.is_empty() {
                continue;
            }

            // FramebufferUpdate message (type 0, pad 0, rect_count: u16)
            let mut header = Vec::with_capacity(4);
            header.push(0); // message-type = FramebufferUpdate
            header.push(0); // padding
            header.extend_from_slice(&(frame.dirty_rects.len() as u16).to_be_bytes());

            if writer.write_all(&header).await.is_err() {
                break;
            }

            for rect in &frame.dirty_rects {
                let encoded_pixels = encode_raw_rect(
                    &frame.rgba,
                    frame.width,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                );

                let mut rect_hdr = [0u8; 12];
                rect_hdr[0..2].copy_from_slice(&rect.x.to_be_bytes());
                rect_hdr[2..4].copy_from_slice(&rect.y.to_be_bytes());
                rect_hdr[4..6].copy_from_slice(&rect.width.to_be_bytes());
                rect_hdr[6..8].copy_from_slice(&rect.height.to_be_bytes());
                rect_hdr[8..12].copy_from_slice(&0i32.to_be_bytes()); // Encoding 0 = Raw

                if writer.write_all(&rect_hdr).await.is_err() {
                    break;
                }
                if writer.write_all(&encoded_pixels).await.is_err() {
                    break;
                }
            }

            if writer.flush().await.is_err() {
                break;
            }
        }
    });

    tokio::select! {
        _ = read_task => {},
        _ = write_task => {},
    }

    tracing::info!(guest_id = %gid_writer, "Guest connection completed or disconnected");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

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
}
