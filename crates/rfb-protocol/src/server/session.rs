use super::GuestEvent;
use super::GuestInfo;
use super::HostConfig;
use super::encoders::build_server_cut_text;
use super::encoders::encode_orchard_xor_rect;
use super::encoders::encode_raw_rect_with_format;
use super::encoders::encode_zrle_rect_stream;
use super::frame::FrameView;
use super::frame::ServerRect;
use super::handshake::server_handshake;
use super::messages::ClientMessage;
use super::messages::read_client_message;
use crate::OrchardWireControl;
use crate::RfbError;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::io::AsyncRead;
use tokio::io::AsyncWrite;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Mutex;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
pub(super) async fn handle_client_session<S, F>(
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
