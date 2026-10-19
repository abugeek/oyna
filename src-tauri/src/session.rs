//! Asynchronous background session tasks for each connected Mac Mini.

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::time::{interval, Duration};

use orchardpane_mac_input_bridge::KeyAction;
use orchardpane_orchard_stream::StreamEngine;
use orchardpane_rfb_protocol::decoder::{CursorShape, DecodedUpdate};
use orchardpane_rfb_protocol::{
    connect_split, Credentials, DirtyRect, OrchardWireControl, RfbError, ServerEvent, ServerInit,
};

#[derive(Debug)]
pub(crate) enum SessionCommand {
    KeyEvent {
        down: bool,
        keysym: u32,
    },
    ExecuteChord(Vec<KeyAction>),
    PointerEvent {
        button_mask: u8,
        x: u16,
        y: u16,
    },
    WheelSteps {
        x: u16,
        y: u16,
        steps_x: i32,
        steps_y: i32,
    },
    ClientClipboard(String),
    FileChunk(Vec<u8>),
    /// Asks for a non-incremental framebuffer update (used when a UI viewport
    /// attaches after the initial full frame may already have been consumed).
    RefreshFull,
    SetQualityMode(String),
    SwitchDisplay(u32),
    Disconnect,
}

/// Sent by the reader after it has fully consumed one `FramebufferUpdate`.
/// The writer only requests the next update after receiving this barrier,
/// which keeps exactly one update request in flight on a healthy connection.
#[derive(Debug, Clone, Copy)]
struct FrameBarrier {
    width: u16,
    height: u16,
    full_refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FrameBatchPayload {
    pub mac_id: String,
    pub rects: Vec<DirtyRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CursorUpdatePayload {
    pub mac_id: String,
    pub cursor: CursorShape,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CursorMovedPayload {
    pub peer_id: String,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ClipboardPayload {
    pub mac_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PeerResizedPayload {
    pub mac_id: String,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PeerDisconnectedPayload {
    pub mac_id: String,
    pub reason: String,
}

use std::sync::Arc;
use tokio::sync::Mutex;

/// UI viewport channels attached to one session, keyed by a client-generated
/// channel id. Several viewports (1x2/2x2 layouts) can watch the same peer,
/// and re-attaching with a fresh id never clobbers another viewport's channel.
pub(crate) type FrameChannels =
    Arc<Mutex<std::collections::HashMap<String, Channel<InvokeResponseBody>>>>;

/// Sends one packed frame to every attached viewport channel, dropping any
/// channel whose webview has gone away. Returns how many viewports received it.
async fn broadcast_frame(channels: &FrameChannels, payload: Vec<u8>) -> usize {
    let mut guard = channels.lock().await;
    if guard.is_empty() {
        return 0;
    }
    let ids: Vec<String> = guard.keys().cloned().collect();
    let Some((last, rest)) = ids.split_last() else {
        return 0;
    };
    let mut sent = 0usize;
    let mut dead: Vec<&str> = Vec::new();
    for id in rest {
        if let Some(channel) = guard.get(id) {
            match channel.send(InvokeResponseBody::Raw(payload.clone())) {
                Ok(()) => sent += 1,
                Err(e) => {
                    tracing::debug!(channel_id = %id, error = %e, "Dropping frame channel with closed webview");
                    dead.push(id.as_str());
                }
            }
        }
    }
    if let Some(channel) = guard.get(last) {
        match channel.send(InvokeResponseBody::Raw(payload)) {
            Ok(()) => sent += 1,
            Err(e) => {
                tracing::debug!(channel_id = %last, error = %e, "Dropping frame channel with closed webview");
                dead.push(last.as_str());
            }
        }
    }
    for id in dead {
        guard.remove(id);
    }
    sent
}

pub(crate) struct MacSessionHandle {
    pub server_init: ServerInit,
    pub cmd_tx: mpsc::Sender<SessionCommand>,
    pub frame_channels: FrameChannels,
    pub stream_engine: Arc<Mutex<StreamEngine>>,
}

impl std::fmt::Debug for MacSessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSessionHandle")
            .field("server_init", &self.server_init)
            .finish_non_exhaustive()
    }
}

impl MacSessionHandle {
    pub(crate) async fn spawn(
        app: AppHandle,
        mac_id: String,
        host: &str,
        port: u16,
        creds: &Credentials,
        stream_engine: Arc<Mutex<StreamEngine>>,
    ) -> Result<Self, RfbError> {
        let (server_init, mut reader, mut writer) = connect_split(host, port, creds).await?;
        let is_orchard_host = server_init.desktop_name.contains("OrchardPane");
        let is_apple_server = server_init.is_apple_server;
        {
            let mut eng = stream_engine.lock().await;
            eng.width = u32::from(server_init.width);
            eng.height = u32::from(server_init.height);
            eng.metrics.transport = if is_orchard_host {
                "OrchardStream (QUIC)"
            } else if is_apple_server {
                "Apple Screen Sharing (RFB 3.889)"
            } else {
                "RFB"
            }
            .to_string();
        }
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<SessionCommand>(256);
        let (frame_barrier_tx, mut frame_barrier_rx) = mpsc::unbounded_channel::<FrameBarrier>();
        let write_mac_id = mac_id.clone();
        let read_mac_id = mac_id;
        let cmd_tx_clone = cmd_tx.clone();
        let app_reader = app.clone();
        let frame_channels: FrameChannels = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let reader_channels = Arc::clone(&frame_channels);
        let engine_reader = Arc::clone(&stream_engine);
        let mcast_channels = Arc::clone(&frame_channels);
        let mcast_engine = Arc::clone(&stream_engine);
        let mcast_running = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mcast_running_writer = Arc::clone(&mcast_running);
        // Set when the disconnect was requested locally (peer replaced on
        // reconnect, explicit disconnect, or app shutdown) so the reader task
        // does not emit a spurious `peer-disconnected` event for a session the
        // UI is intentionally replacing.
        let local_disconnect = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let local_disconnect_writer = Arc::clone(&local_disconnect);
        let local_disconnect_reader = Arc::clone(&local_disconnect);

        tokio::spawn(async move {
            let mut ping_ticker = interval(Duration::from_secs(2));
            // Watchdog: guarantees the single-outstanding flow control can
            // always recover if a reply never arrives (Apple's server
            // coalesces queued requests, and a lost reply would otherwise
            // freeze the stream forever).
            let mut stall_ticker = interval(Duration::from_secs(3));
            let mut last_progress = tokio::time::Instant::now();
            // `connect_split` already sent the initial non-incremental request.
            let mut outstanding_requests: u32 = 1;
            let mut pending_full_refresh = false;
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            SessionCommand::SetQualityMode(mode) => {
                                if is_apple_server {
                                    // Apple hosts re-negotiate their codec
                                    // tier with a fresh SetEncodings call:
                                    // UltraText asks for bit-exact 32-bit zlib,
                                    // every other preset keeps the 0x3ea fast
                                    // path. Ask for a full repaint so the new
                                    // codec covers the screen immediately.
                                    let lossless = mode == "UltraText";
                                    let encodings = orchardpane_rfb_protocol::apple_encodings(lossless);
                                    if let Err(e) = writer.set_encodings(&encodings).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to renegotiate Apple encodings");
                                        continue;
                                    }
                                    tracing::info!(
                                        mac_id = %write_mac_id,
                                        %mode,
                                        lossless,
                                        "Renegotiated Apple screen sharing encodings"
                                    );
                                    if outstanding_requests == 0 {
                                        if let Err(e) = writer.request_framebuffer_update(false).await {
                                            tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to request full repaint after encoding change");
                                            break;
                                        }
                                        outstanding_requests = 1;
                                    } else {
                                        pending_full_refresh = true;
                                    }
                                    last_progress = tokio::time::Instant::now();
                                    continue;
                                }
                                if !is_orchard_host {
                                    tracing::debug!(
                                        mac_id = %write_mac_id,
                                        %mode,
                                        "Ignoring OrchardStream quality control for standard RFB peer"
                                    );
                                    continue;
                                }
                                let is_mcast = mode == "LanBroadcast";
                                if is_mcast && !mcast_running_writer.swap(true, std::sync::atomic::Ordering::SeqCst) {
                                    let channel_for_mcast = Arc::clone(&mcast_channels);
                                    let mcast_flag = Arc::clone(&mcast_running_writer);
                                    let engine_for_mcast = Arc::clone(&mcast_engine);
                                    tokio::spawn(async move {
                                        let mut receiver = match orchardpane_orchard_stream::MulticastReceiver::join(orchardpane_orchard_stream::MULTICAST_PORT).await {
                                            Ok(r) => r,
                                            Err(e) => {
                                                tracing::warn!("Failed to join multicast screen broadcast: {e}");
                                                mcast_flag.store(false, std::sync::atomic::Ordering::SeqCst);
                                                return;
                                            }
                                        };
                                        tracing::info!("Joined multicast screen broadcast on port {}", orchardpane_orchard_stream::MULTICAST_PORT);

                                        let mut buf = vec![0u8; 65536];
                                        let mut frame_payload = Vec::new();

                                        while mcast_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                            match receiver.recv_packet(&mut buf).await {
                                                Ok(Some((_group_id, group_data, is_last_group))) => {
                                                    frame_payload.extend_from_slice(&group_data);
                                                    if is_last_group {
                                                        if !frame_payload.is_empty() {
                                                            let payload_len = frame_payload.len();
                                                            {
                                                                let mut eng = engine_for_mcast.lock().await;
                                                                eng.record_incoming_frame(payload_len, 0.5, 1);
                                                            }
                                                            let _ = broadcast_frame(
                                                                &channel_for_mcast,
                                                                std::mem::take(&mut frame_payload),
                                                            )
                                                            .await;
                                                        }
                                                        frame_payload.clear();
                                                    }
                                                }
                                                Ok(None) => {}
                                                Err(e) => {
                                                    tracing::warn!("Multicast receive packet error: {e}");
                                                }
                                            }
                                        }
                                    });
                                } else if !is_mcast {
                                    mcast_running_writer.store(false, std::sync::atomic::Ordering::SeqCst);
                                }

                                if let Err(e) = writer.send_orchard_control(&OrchardWireControl::SetQualityMode { mode }).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send SetQualityMode control");
                                }
                            }
                            SessionCommand::SwitchDisplay(display_id) => {
                                if is_orchard_host {
                                    if let Err(e) = writer.send_orchard_control(&OrchardWireControl::SwitchDisplay { display_id }).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send OrchardWireControl::SwitchDisplay");
                                    }
                                }
                            }
                            SessionCommand::KeyEvent { down, keysym } => {
                                if let Err(e) = writer.send_key_event(down, keysym).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send key event");
                                }
                            }
                            SessionCommand::ExecuteChord(chord) => {
                                for step in chord {
                                    if let Err(e) = writer.send_key_event(step.down, step.keysym).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send chord step");
                                    }
                                    if step.down {
                                        tokio::time::sleep(Duration::from_millis(18)).await;
                                    } else {
                                        tokio::time::sleep(Duration::from_millis(12)).await;
                                    }
                                }
                            }
                            SessionCommand::PointerEvent { button_mask, x, y } => {
                                if let Err(e) = writer.send_pointer_event(button_mask, x, y).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send pointer event");
                                }
                            }
                            SessionCommand::WheelSteps { x, y, steps_x, steps_y } => {
                                let v_mask = if steps_y < 0 { 8u8 } else { 16u8 };
                                for _ in 0..steps_y.unsigned_abs().min(8) {
                                    if let Err(e) = writer.send_pointer_event(v_mask, x, y).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send vertical scroll wheel event");
                                    }
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                                let h_mask = if steps_x < 0 { 32u8 } else { 64u8 };
                                for _ in 0..steps_x.unsigned_abs().min(8) {
                                    if let Err(e) = writer.send_pointer_event(h_mask, x, y).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send horizontal scroll wheel event");
                                    }
                                    let _ = writer.send_pointer_event(0, x, y).await;
                                }
                            }
                            SessionCommand::ClientClipboard(text) => {
                                if let Err(e) = writer.send_client_cut_text(&text).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send clipboard text");
                                }
                            }
                            SessionCommand::FileChunk(data) => {
                                if !is_orchard_host {
                                    tracing::debug!(
                                        mac_id = %write_mac_id,
                                        bytes = data.len(),
                                        "Ignoring OrchardPane file chunk for standard RFB peer"
                                    );
                                    continue;
                                }
                                if let Err(e) = writer.send_file_chunk(&data).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send file chunk");
                                }
                            }
                            SessionCommand::RefreshFull => {
                                if outstanding_requests >= 1 {
                                    // Never allow more than one request in
                                    // flight: Apple's Screen Sharing coalesces
                                    // queued FramebufferUpdateRequests into a
                                    // single update, which would otherwise leak
                                    // the outstanding count and freeze the
                                    // stream. Fold this into the next barrier.
                                    pending_full_refresh = true;
                                    tracing::debug!(mac_id = %write_mac_id, "Deferring full refresh until the next frame barrier");
                                    continue;
                                }
                                if let Err(e) = writer.request_framebuffer_update(false).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to request full framebuffer refresh");
                                    break;
                                }
                                outstanding_requests = 1;
                                last_progress = tokio::time::Instant::now();
                            }
                            SessionCommand::Disconnect => {
                                tracing::info!(mac_id = %write_mac_id, "Disconnecting RFB session loop");
                                local_disconnect_writer.store(true, std::sync::atomic::Ordering::SeqCst);
                                mcast_running_writer.store(false, std::sync::atomic::Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                    _ = ping_ticker.tick(), if is_orchard_host => {
                        let now_us = u64::try_from(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_micros(),
                        )
                        .unwrap_or(0);
                        if let Err(e) = writer.send_orchard_control(&OrchardWireControl::Ping { timestamp_us: now_us }).await {
                            tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send OrchardWireControl::Ping");
                        }
                    }
                    Some(barrier) = frame_barrier_rx.recv() => {
                        // One server update has been fully consumed. Only now
                        // is it safe to ask for the next one; any earlier request
                        // would build a growing queue on Apple's server.
                        last_progress = tokio::time::Instant::now();
                        writer.width = barrier.width;
                        writer.height = barrier.height;
                        pending_full_refresh |= barrier.full_refresh;
                        outstanding_requests = outstanding_requests.saturating_sub(1);
                        if outstanding_requests == 0 {
                            let incremental = !pending_full_refresh;
                            pending_full_refresh = false;
                            if let Err(e) = writer.request_framebuffer_update(incremental).await {
                                tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
                                break;
                            }
                            outstanding_requests = 1;
                        }
                    }
                    _ = stall_ticker.tick() => {
                        // Strictly one request is kept in flight; if its reply
                        // never comes (server coalesced queued requests, or the
                        // update was lost), re-issue it instead of freezing.
                        if outstanding_requests >= 1
                            && last_progress.elapsed() > Duration::from_secs(3)
                        {
                            tracing::debug!(
                                mac_id = %write_mac_id,
                                "No framebuffer update for 3s; re-issuing request to unstick the stream"
                            );
                            let incremental = !pending_full_refresh;
                            pending_full_refresh = false;
                            if let Err(e) = writer.request_framebuffer_update(incremental).await {
                                tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
                                break;
                            }
                            outstanding_requests = 1;
                            last_progress = tokio::time::Instant::now();
                        }
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut current_w = server_init.width;
            let mut current_h = server_init.height;
            let mut pending_full_refresh = false;
            let mut last_wire_bytes = 0u64;
            loop {
                let event = match reader.read_next_event().await {
                    Ok(event) => event,
                    Err(e) => {
                        if local_disconnect_reader.load(std::sync::atomic::Ordering::SeqCst) {
                            tracing::debug!(mac_id = %read_mac_id, error = %e, "RFB reader loop ended after local disconnect");
                        } else {
                            tracing::warn!(mac_id = %read_mac_id, error = %e, "RFB reader loop ended with error");
                        }
                        break;
                    }
                };
                let wire_bytes = reader.wire_bytes();
                let wire_delta = wire_bytes.saturating_sub(last_wire_bytes);
                last_wire_bytes = wire_bytes;
                if wire_delta > 0 {
                    // Wire accounting covers every server event (frames,
                    // clipboard, bell, pong, ...) so throughput is not
                    // under-reported on quiet or non-frame traffic.
                    engine_reader.lock().await.record_network_bytes(wire_delta);
                }
                match event {
                    ServerEvent::FrameUpdates(updates) => {
                        let mut rects = Vec::new();
                        for u in updates {
                            match u {
                                DecodedUpdate::Rect(r) => rects.push(r),
                                DecodedUpdate::Cursor(c) => {
                                    if let Err(e) = app_reader.emit(
                                        "mac-cursor-update",
                                        CursorUpdatePayload {
                                            mac_id: read_mac_id.clone(),
                                            cursor: c,
                                        },
                                    ) {
                                        tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-cursor-update");
                                    }
                                }
                                DecodedUpdate::CursorMoved { x, y } => {
                                    tracing::trace!(mac_id = %read_mac_id, x, y, "Remote cursor position changed");
                                    if let Err(e) = app_reader.emit(
                                        "peer-cursor-moved",
                                        CursorMovedPayload {
                                            peer_id: read_mac_id.clone(),
                                            x,
                                            y,
                                        },
                                    ) {
                                        tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit peer-cursor-moved");
                                    }
                                }
                                DecodedUpdate::Resized { width, height } => {
                                    tracing::info!(mac_id = %read_mac_id, width, height, "Remote screen resized");
                                    current_w = width;
                                    current_h = height;
                                    pending_full_refresh = true;
                                    {
                                        let mut eng = engine_reader.lock().await;
                                        eng.width = u32::from(width);
                                        eng.height = u32::from(height);
                                    }
                                    if let Err(e) = app_reader.emit(
                                        "peer-resized",
                                        PeerResizedPayload {
                                            mac_id: read_mac_id.clone(),
                                            width,
                                            height,
                                        },
                                    ) {
                                        tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit peer-resized");
                                    }
                                }
                            }
                        }
                        if !rects.is_empty() {
                            let t0 = std::time::Instant::now();
                            let rect_count = rects.len();
                            let packed = orchardpane_rfb_protocol::pack_binary_frame_batch(
                                current_w, current_h, &rects,
                            );
                            let decode_ms = t0.elapsed().as_secs_f64() * 1000.0;
                            let packed_len = packed.len();
                            let encoding = reader
                                .decoder
                                .last_frame_encoding()
                                .and_then(orchardpane_rfb_protocol::encodings::encoding_label);
                            {
                                let mut engine = engine_reader.lock().await;
                                engine.record_incoming_frame(packed_len, decode_ms, rect_count);
                                engine.note_encoding(encoding);
                            }
                            let delivered = broadcast_frame(&reader_channels, packed).await;
                            if delivered == 0 {
                                if let Err(e) = app_reader.emit(
                                    "mac-frame-update",
                                    FrameBatchPayload {
                                        mac_id: read_mac_id.clone(),
                                        rects,
                                    },
                                ) {
                                    tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-frame-update");
                                }
                            }
                        }

                        // The frame is fully decoded, forwarded, and no longer
                        // references the socket. This is the only point where a
                        // new incremental request may be issued.
                        let barrier = FrameBarrier {
                            width: current_w,
                            height: current_h,
                            full_refresh: pending_full_refresh,
                        };
                        pending_full_refresh = false;
                        if frame_barrier_tx.send(barrier).is_err() {
                            tracing::debug!(mac_id = %read_mac_id, "Writer task ended; stopping reader loop");
                            break;
                        }
                    }
                    ServerEvent::RemoteClipboard(text) => {
                        if let Err(e) = app_reader.emit(
                            "mac-clipboard-update",
                            ClipboardPayload {
                                mac_id: read_mac_id.clone(),
                                text,
                            },
                        ) {
                            tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit mac-clipboard-update");
                        }
                    }
                    ServerEvent::ContinuousUpdatesEnded => {
                        tracing::debug!(
                            mac_id = %read_mac_id,
                            "Server ended continuous updates (not enabled); ignoring"
                        );
                    }
                    ServerEvent::Ignored => {}
                    ServerEvent::Bell => {
                        tracing::debug!(mac_id = %read_mac_id, "Server sent bell");
                    }
                    ServerEvent::Pong { timestamp_us } => {
                        let now_us = u64::try_from(
                            std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_micros(),
                        )
                        .unwrap_or(0);
                        #[allow(clippy::cast_precision_loss)]
                        let rtt_ms = (now_us.saturating_sub(timestamp_us)) as f64 / 1000.0;
                        let mut engine = engine_reader.lock().await;
                        let fps = engine.metrics.fps;
                        let decode_time_ms = engine.metrics.decode_time_ms;
                        engine.handle_qos_feedback(
                            &orchardpane_orchard_stream::ControlMessage::QoSFeedback {
                                rtt_ms,
                                packet_loss_pct: 0.0,
                                decode_time_ms,
                                fps,
                            },
                        );
                    }
                    ServerEvent::OrchardControl(ctrl) => {
                        if let OrchardWireControl::DisplayList {
                            active_display_id,
                            displays,
                        } = ctrl
                        {
                            tracing::info!(mac_id = %read_mac_id, active_display_id, count = displays.len(), "Received peer display list");
                            if let Err(e) = app_reader.emit(
                                "peer-displays-updated",
                                serde_json::json!({
                                    "mac_id": read_mac_id.clone(),
                                    "active_display_id": active_display_id,
                                    "displays": displays,
                                }),
                            ) {
                                tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit peer-displays-updated");
                            }
                        }
                    }
                    ServerEvent::Audio(pkt) => {
                        // PCM crosses the webview IPC as base64: a JSON number
                        // array costs ~5x the bytes and heavy parse time, which
                        // is far too slow for real-time audio.
                        let pcm_base64 =
                            base64::engine::general_purpose::STANDARD.encode(&pkt.pcm_i16_le);
                        if let Err(e) = app_reader.emit(
                            "peer-audio-frame",
                            serde_json::json!({
                                "mac_id": read_mac_id.clone(),
                                "sample_rate": pkt.sample_rate,
                                "channels": pkt.channels,
                                "pcm_i16_le_base64": pcm_base64,
                            }),
                        ) {
                            tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit peer-audio-frame");
                        }
                    }
                }
            }

            tracing::info!(mac_id = %read_mac_id, "RFB reader loop finished, notifying writer and UI");
            let _ = cmd_tx_clone.send(SessionCommand::Disconnect).await;
            if local_disconnect_reader.load(std::sync::atomic::Ordering::SeqCst) {
                // Session was intentionally torn down (replaced on reconnect,
                // explicit disconnect, or shutdown); the UI already owns the
                // new state and must not be flipped back to disconnected.
                tracing::debug!(mac_id = %read_mac_id, "Suppressing peer-disconnected event for locally initiated disconnect");
            } else if let Err(e) = app_reader.emit(
                "peer-disconnected",
                PeerDisconnectedPayload {
                    mac_id: read_mac_id.clone(),
                    reason: "Remote peer closed connection or session terminated".into(),
                },
            ) {
                tracing::warn!(mac_id = %read_mac_id, error = %e, "Failed to emit peer-disconnected");
            }
        });

        Ok(Self {
            server_init,
            cmd_tx,
            frame_channels,
            stream_engine,
        })
    }
}
