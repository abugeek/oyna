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

/// How long to wait for in-flight replies to drain before sending the lossless
/// settle repaint anyway. Apple's host holds incremental requests while idle, so
/// waiting for a fully empty window can block refinement forever.
const SETTLE_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

/// How long to wait for the settle repaint to complete before unblocking the
/// request window again.
const SETTLE_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);

/// Maximum number of `FramebufferUpdateRequest`s kept in flight against an
/// Apple Screen Sharing host.
///
/// Historically this was hard-coded to one: Apple's `screensharingd` coalesces
/// queued requests into a single update, and keeping a second request in flight
/// would leak the outstanding count and stall the stream. That was
/// over-conservative, however: a depth of one serializes every frame as
/// `server encode + network RTT + client decode`, which caps an Apple session
/// at roughly 20 FPS regardless of available bandwidth.
///
/// The barrier accounting below tolerates a bounded window by only treating a
/// reply as consuming one slot, and the 3 s stall watchdog re-seeds the window
/// if the server ever collapses replies. Depth is configurable via
/// `ORCHARDPANE_PIPELINE_DEPTH` (clamped to 1..=4) so throughput can be A/B
/// tested against a live host without a rebuild of the UI.
fn pipeline_depth() -> u32 {
    parse_pipeline_depth(std::env::var("ORCHARDPANE_PIPELINE_DEPTH").ok().as_deref())
}

/// Pure parser for the pipeline-depth override (clamped to 1..=4, defaulting
/// to 2 when unset or unparseable).
fn parse_pipeline_depth(raw: Option<&str>) -> u32 {
    const MAX_DEPTH: u32 = 4;
    raw.and_then(|value| value.trim().parse::<u32>().ok())
        .map_or(2, |depth| depth.clamp(1, MAX_DEPTH))
}

/// How long the remote screen must be motionless before `BalancedAdaptive`
/// requests a lossless `0x06` refinement pass over the dirty region.
///
/// Apple's lossless rectangles cost roughly 5x the decode time of the motion
/// `0x3ea` codec (measured ~80-100 ms vs ~17 ms). The historical 220 ms
/// threshold triggered these expensive passes between closely-spaced scroll or
/// drag events, reading as periodic stutter. Raising the settle window keeps
/// interactive motion on the cheap codec and only pays for lossless clarity
/// once the screen has actually come to rest. Configurable via
/// `ORCHARDPANE_LOSSLESS_SETTLE_MS`.
fn lossless_settle_delay() -> Duration {
    parse_lossless_settle_delay(
        std::env::var("ORCHARDPANE_LOSSLESS_SETTLE_MS")
            .ok()
            .as_deref(),
    )
}

/// Pure parser for the lossless settle delay (clamped to 60..=5000 ms,
/// defaulting to 400 ms when unset or unparseable).
fn parse_lossless_settle_delay(raw: Option<&str>) -> Duration {
    let default_ms = 400;
    let ms = raw
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map_or(default_ms, |ms| ms.clamp(60, 5_000));
    Duration::from_millis(ms)
}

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

/// Sent by the reader to drive the writer's request pipeline and adaptive
/// lossless refinement state machine.
#[derive(Debug, Clone, Copy)]
struct FrameBarrier {
    width: u16,
    height: u16,
    counts_as_reply: bool,
    full_refresh: bool,
    resized: bool,
    frame_encoding: Option<i32>,
    dirty_bounds: Option<(u16, u16, u16, u16)>,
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
        let last_request_us = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let last_request_us_writer = Arc::clone(&last_request_us);
        let last_request_us_reader = Arc::clone(&last_request_us);

        let now_epoch_us = || -> u64 {
            u64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros(),
            )
            .unwrap_or(0)
        };
        last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);

        tokio::spawn(async move {
            let mut ping_ticker = interval(Duration::from_secs(2));
            // Watchdog: guarantees the single-outstanding flow control can
            // always recover if a reply never arrives (Apple's server
            // coalesces queued requests, and a lost reply would otherwise
            // freeze the stream forever).
            let mut stall_ticker = interval(Duration::from_secs(3));
            // Settling ticker for BalancedAdaptive 0x3ea -> 0x06 lossless refinement on Apple hosts.
            let mut settle_ticker = interval(Duration::from_millis(60));
            let mut last_progress = tokio::time::Instant::now();
            let mut last_motion_at = tokio::time::Instant::now();
            // `connect_split` already sent the initial non-incremental request.
            let mut outstanding_requests: u32 = 1;
            let max_in_flight = pipeline_depth();
            let lossless_settle_delay = lossless_settle_delay();
            tracing::info!(
                mac_id = %write_mac_id,
                pipeline_depth = max_in_flight,
                lossless_settle_ms = lossless_settle_delay.as_millis(),
                "Configured RFB request pipeline"
            );
            let mut pending_full_refresh = false;
            let mut current_quality_mode = String::from("BalancedAdaptive");
            let mut pending_lossless_settle = false;
            let mut awaiting_lossless_settle_frame = false;
            // BalancedAdaptive hybrid state: the session rests on the bit-exact
            // zlib tier and only drops to Apple's cheap 0x3ea tier while a large
            // region is in motion. A full-screen lossless frame costs ~160 ms on
            // the host (measured: 8.29 MB at ~52 MB/s), so staying lossless
            // during video or a full-screen drag crawls at 4-5 fps. 0x3ea costs
            // ~50 ms per frame, ~4x faster, at the price of 5-bit colour - which
            // is acceptable transiently but must never be the resting image.
            let mut lossy_motion_mode = false;
            let mut settle_target_bottom: u16 = 0;
            let mut settle_requested_at = tokio::time::Instant::now();
            loop {
                tokio::select! {
                    Some(cmd) = cmd_rx.recv() => {
                        match cmd {
                            SessionCommand::SetQualityMode(mode) => {
                                current_quality_mode.clone_from(&mode);
                                pending_lossless_settle = false;
                                awaiting_lossless_settle_frame = false;
                                lossy_motion_mode = false;
                                if is_apple_server {
                                    // Apple hosts re-negotiate their codec
                                    // tier with a fresh SetEncodings call.
                                    //
                                    // Every tier except `HighFramerate` starts on
                                    // bit-exact 32-bit zlib. `BalancedAdaptive`
                                    // additionally drops to 0x3ea on its own while
                                    // a large region moves, then settles back to
                                    // lossless once the screen goes quiet.
                                    let lossless = mode != "HighFramerate";
                                    let encodings = orchardpane_rfb_protocol::apple_encodings(lossless);
                                    if let Err(e) = writer.set_encodings(&encodings).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to renegotiate Apple encodings");
                                        continue;
                                    }
                                    if let Err(error) = writer
                                        .send_auto_framebuffer_update(0, 0, writer.width, writer.height)
                                        .await {
                                        tracing::warn!(?error, "writer.send_auto_framebuffer_update failed");
                                    }
                                    tracing::info!(
                                        mac_id = %write_mac_id,
                                        %mode,
                                        lossless,
                                        "Renegotiated Apple screen sharing encodings"
                                    );
                                    if outstanding_requests == 0 {
                                        last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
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
                                                            // Returns the receiver count; zero is normal with no viewers.
                                                            broadcast_frame(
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
                                    if let Err(error) = writer.send_pointer_event(0, x, y).await {
                                        tracing::warn!(?error, "writer.send_pointer_event failed");
                                    }
                                }
                                let h_mask = if steps_x < 0 { 32u8 } else { 64u8 };
                                for _ in 0..steps_x.unsigned_abs().min(8) {
                                    if let Err(e) = writer.send_pointer_event(h_mask, x, y).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send horizontal scroll wheel event");
                                    }
                                    if let Err(error) = writer.send_pointer_event(0, x, y).await {
                                        tracing::warn!(?error, "writer.send_pointer_event failed");
                                    }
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
                                    // A full (non-incremental) repaint must be
                                    // exclusive: it resets the framebuffer, and
                                    // reordering it against in-flight incremental
                                    // replies corrupts the visible image. Fold it
                                    // into the next frame barrier instead.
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
                        last_progress = tokio::time::Instant::now();
                        writer.width = barrier.width;
                        writer.height = barrier.height;
                        pending_full_refresh |= barrier.full_refresh;

                        if is_apple_server && barrier.resized {
                            if let Err(error) = writer
                                .send_auto_framebuffer_update(0, 0, writer.width, writer.height)
                                .await {
                                tracing::warn!(?error, "writer.send_auto_framebuffer_update failed");
                            }
                        }

                        let mut lossless_settle_completed = false;
                        if is_apple_server && current_quality_mode == "BalancedAdaptive" {
                            if barrier.frame_encoding == Some(0x3ea) {
                                last_motion_at = tokio::time::Instant::now();
                                pending_lossless_settle = true;
                                lossy_motion_mode = true;
                            } else if barrier.frame_encoding == Some(6)
                                && awaiting_lossless_settle_frame
                                && barrier
                                    .dirty_bounds
                                    .is_none_or(|(_, _, _, by1)| by1 >= settle_target_bottom)
                            {
                                awaiting_lossless_settle_frame = false;
                                lossless_settle_completed = true;
                                lossy_motion_mode = false;
                                tracing::debug!(
                                    mac_id = %write_mac_id,
                                    "Apple lossless settle complete; resting on lossless tier"
                                );
                                // Deliberately do NOT restore the 0x3ea tier
                                // here. The refined frame is the resting image;
                                // the next large movement re-enters the fast tier
                                // on demand.
                            }

                            // Enter the fast tier when a large region changes at
                            // once. Small updates (caret, clock, a text cursor)
                            // stay lossless: they are cheap either way, and
                            // switching there would only add colour banding to a
                            // still image. The frame that completes a lossless
                            // settle repaint is excluded so the settle cannot
                            // immediately bounce back into the fast tier.
                            if !lossy_motion_mode
                                && !lossless_settle_completed
                                && !awaiting_lossless_settle_frame
                                && !pending_full_refresh
                            {
                                if let Some((x0, y0, x1, y1)) = barrier.dirty_bounds {
                                    let area = u64::from(x1 - x0) * u64::from(y1 - y0);
                                    let screen =
                                        u64::from(barrier.width) * u64::from(barrier.height);
                                    if screen > 0 && area.saturating_mul(16) >= screen {
                                        let fast_encodings =
                                            orchardpane_rfb_protocol::apple_encodings(false);
                                        if writer.set_encodings(&fast_encodings).await.is_ok() {
                                            lossy_motion_mode = true;
                                            pending_lossless_settle = false;
                                            tracing::debug!(
                                                mac_id = %write_mac_id,
                                                area_pct = area.saturating_mul(100) / screen,
                                                "Large update; switching to fast 0x3ea tier for motion"
                                            );
                                        }
                                    }
                                }
                            }
                        }

                        if barrier.counts_as_reply {
                            outstanding_requests = outstanding_requests.saturating_sub(1);
                        }
                        // Top the request window back up. With the default
                        // depth of one this is the historical lockstep; with a
                        // larger window the client keeps several incremental
                        // requests in flight so the server can overlap encode
                        // with the network RTT instead of idling between
                        // frames.
                        let slot_freed = barrier.counts_as_reply || lossless_settle_completed;
                        if !awaiting_lossless_settle_frame {
                            if pending_full_refresh {
                                // Full repaint must be exclusive: wait until
                                // every outstanding reply has drained.
                                if outstanding_requests == 0 {
                                    pending_full_refresh = false;
                                    last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
                                    if let Err(e) = writer.request_framebuffer_update(false).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
                                        break;
                                    }
                                    outstanding_requests = 1;
                                }
                            } else if slot_freed || outstanding_requests == 0 {
                                // Top the window back up. `outstanding_requests
                                // == 0` is included so a barrier that carries no
                                // reply accounting can never leave the stream
                                // with zero in-flight requests (a stall the 3 s
                                // watchdog would otherwise have to recover).
                                let mut issued = false;
                                while outstanding_requests < max_in_flight {
                                    last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
                                    if let Err(e) = writer.request_framebuffer_update(true).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
                                        break;
                                    }
                                    outstanding_requests += 1;
                                    issued = true;
                                }
                                if !issued && outstanding_requests == 0 {
                                    // Window fully drained without a freed
                                    // slot (e.g. barrier carried no reply
                                    // accounting); keep at least one request
                                    // alive so the stream never goes idle.
                                    last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
                                    if let Err(e) = writer.request_framebuffer_update(true).await {
                                        tracing::warn!(mac_id = %write_mac_id, error = %e, "Framebuffer update request failed, terminating session");
                                        break;
                                    }
                                    outstanding_requests = 1;
                                }
                            }
                        }
                    }
                    _ = settle_ticker.tick(), if is_apple_server => {
                        if current_quality_mode == "BalancedAdaptive"
                            && pending_lossless_settle
                            && !awaiting_lossless_settle_frame
                            && last_motion_at.elapsed() >= lossless_settle_delay
                            // Prefer a fully drained window before switching the
                            // encoding list: a queued `0x3ea` (lossy) frame that
                            // lands after the lossless repaint paints stale
                            // RGB565 pixels back over the refined region.
                            //
                            // But Apple's host holds incremental requests while
                            // the screen is idle, so the window can stay
                            // non-empty forever. Once the drain grace period
                            // expires, send the repaint anyway: TCP ordering puts
                            // it after every queued reply, so the resting image
                            // is still the lossless one.
                            && (outstanding_requests == 0
                                || last_motion_at.elapsed()
                                    >= lossless_settle_delay + SETTLE_DRAIN_TIMEOUT)
                        {
                            pending_lossless_settle = false;
                            lossy_motion_mode = false;
                            // Refine the whole framebuffer, not just the union of
                            // the last motion frame's dirty bounds. A swept
                            // cursor path leaves lossy pixels outside that
                            // union; only a full lossless repaint guarantees no
                            // stale RGB565 survives on screen.
                            settle_target_bottom = writer.height;
                            awaiting_lossless_settle_frame = true;
                            settle_requested_at = tokio::time::Instant::now();
                            tracing::debug!(
                                mac_id = %write_mac_id,
                                idle_ms = lossless_settle_delay.as_millis(),
                                outstanding_requests,
                                "Apple lossless settle: requesting full-screen lossless repaint"
                            );
                            let lossless_encodings = orchardpane_rfb_protocol::apple_encodings(true);
                            if writer.set_encodings(&lossless_encodings).await.is_ok() {
                                last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
                                if let Err(e) = writer.request_framebuffer_update(false).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to request full lossless settle repaint");
                                    awaiting_lossless_settle_frame = false;
                                } else {
                                    outstanding_requests = 1;
                                    last_progress = tokio::time::Instant::now();
                                }
                            } else {
                                awaiting_lossless_settle_frame = false;
                            }
                        } else if awaiting_lossless_settle_frame
                            && settle_requested_at.elapsed() >= SETTLE_WAIT_TIMEOUT
                        {
                            // The repaint never completed (coalesced away or the
                            // host dropped it). Stop blocking the request window
                            // so the stream cannot stall; the next motion burst
                            // re-arms the settle.
                            awaiting_lossless_settle_frame = false;
                            tracing::debug!(
                                mac_id = %write_mac_id,
                                "Apple lossless settle wait timed out; resuming normal updates"
                            );
                        }
                    }
                    _ = stall_ticker.tick() => {
                        // Recovery path: if no update has arrived for 3s the
                        // server may have coalesced queued requests or dropped a
                        // reply. Re-seed the whole window from scratch instead of
                        // trusting the outstanding count, so a drifted counter
                        // can never freeze the stream.
                        if outstanding_requests >= 1
                            && last_progress.elapsed() > Duration::from_secs(3)
                        {
                            tracing::debug!(
                                mac_id = %write_mac_id,
                                outstanding_requests,
                                "No framebuffer update for 3s; re-seeding request window to unstick the stream"
                            );
                            let incremental = !pending_full_refresh;
                            pending_full_refresh = false;
                            last_request_us_writer.store(now_epoch_us(), std::sync::atomic::Ordering::Relaxed);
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

        let (dispatch_tx, mut dispatch_rx) =
            mpsc::unbounded_channel::<(u16, u16, Vec<DirtyRect>)>();
        let dispatch_channels = Arc::clone(&reader_channels);
        let dispatch_app = app_reader.clone();
        let dispatch_mac_id = read_mac_id.clone();
        tokio::spawn(async move {
            while let Some((mut frame_w, mut frame_h, mut rects)) = dispatch_rx.recv().await {
                // Coalesce any additional dirty-rect batches that queued up while
                // WebView2 IPC was delivering the previous batch, preserving exact
                // causal ordering of rectangles without blocking the TCP socket reader.
                while let Ok((next_w, next_h, next_rects)) = dispatch_rx.try_recv() {
                    if next_w == frame_w
                        && next_h == frame_h
                        && rects.len() + next_rects.len() <= 128
                    {
                        rects.extend(next_rects);
                    } else {
                        let packed = orchardpane_rfb_protocol::pack_binary_frame_batch(
                            frame_w, frame_h, &rects,
                        );
                        let delivered = broadcast_frame(&dispatch_channels, packed).await;
                        if delivered == 0 {
                            if let Err(error) = dispatch_app.emit(
                                "mac-frame-update",
                                FrameBatchPayload {
                                    mac_id: dispatch_mac_id.clone(),
                                    rects,
                                },
                            ) {
                                tracing::debug!(?error, "dispatch_app.emit failed");
                            }
                        }
                        frame_w = next_w;
                        frame_h = next_h;
                        rects = next_rects;
                    }
                }
                let packed =
                    orchardpane_rfb_protocol::pack_binary_frame_batch(frame_w, frame_h, &rects);
                let delivered = broadcast_frame(&dispatch_channels, packed).await;
                if delivered == 0 {
                    if let Err(e) = dispatch_app.emit(
                        "mac-frame-update",
                        FrameBatchPayload {
                            mac_id: dispatch_mac_id.clone(),
                            rects,
                        },
                    ) {
                        tracing::warn!(mac_id = %dispatch_mac_id, error = %e, "Failed to emit mac-frame-update");
                    }
                }
            }
        });

        tokio::spawn(async move {
            let mut current_w = server_init.width;
            let mut current_h = server_init.height;
            let mut last_wire_bytes = 0u64;
            loop {
                let mut frame_decode_start: Option<std::time::Instant> = None;
                let mut header_barrier_sent = false;
                let barrier_tx_header = frame_barrier_tx.clone();
                let header_w = current_w;
                let header_h = current_h;
                let event = match reader
                    .read_next_event_pipelined(|| {
                        frame_decode_start = Some(std::time::Instant::now());
                        // Pipeline the next incremental FramebufferUpdateRequest
                        // immediately upon receiving the frame header so network
                        // RTT overlaps with rectangle decompression.
                        header_barrier_sent = barrier_tx_header
                            .send(FrameBarrier {
                                width: header_w,
                                height: header_h,
                                counts_as_reply: true,
                                full_refresh: false,
                                resized: false,
                                frame_encoding: None,
                                dirty_bounds: None,
                            })
                            .is_ok();
                    })
                    .await
                {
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
                        let decode_ms = frame_decode_start
                            .map_or(0.2, |t0| t0.elapsed().as_secs_f64() * 1000.0);
                        let mut rects = Vec::new();
                        let mut resized_in_frame = false;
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
                                    resized_in_frame = true;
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
                        let raw_encoding = reader.decoder.last_frame_encoding();
                        let dirty_bounds = if rects.is_empty() {
                            None
                        } else {
                            let mut x0 = u16::MAX;
                            let mut y0 = u16::MAX;
                            let mut x1 = 0u16;
                            let mut y1 = 0u16;
                            for r in &rects {
                                x0 = x0.min(r.x);
                                y0 = y0.min(r.y);
                                x1 = x1.max(r.x.saturating_add(r.width));
                                y1 = y1.max(r.y.saturating_add(r.height));
                            }
                            Some((x0, y0, x1, y1))
                        };
                        if !rects.is_empty() {
                            let packed_len: usize =
                                8 + rects.iter().map(|r| 8 + r.rgba.len()).sum::<usize>();
                            let encoding = raw_encoding
                                .and_then(orchardpane_rfb_protocol::encodings::encoding_label);
                            let sent_us =
                                last_request_us_reader.load(std::sync::atomic::Ordering::Relaxed);
                            let now_us = u64::try_from(
                                std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .unwrap_or_default()
                                    .as_micros(),
                            )
                            .unwrap_or(0);
                            #[allow(clippy::cast_precision_loss)]
                            let turnaround_ms = (now_us.saturating_sub(sent_us)) as f64 / 1000.0;
                            {
                                let mut engine = engine_reader.lock().await;
                                // Standard RFB / Apple peers have no OrchardStream
                                // tile pipeline, so there are no lossless
                                // refinement tiles to report. Passing `rect_count`
                                // here previously mislabelled ordinary rectangles
                                // as 4:4:4 refinement work in the HUD.
                                engine.record_incoming_frame(packed_len, decode_ms, 0);
                                engine.note_encoding(encoding);
                                // Report the full request->frame turnaround as the
                                // round-trip latency. Earlier versions discarded
                                // samples above 35 ms and subtracted client decode
                                // time; that hid exactly the slow frames a user
                                // perceives as lag. Keep every finite sample so the
                                // HUD reflects what is actually felt.
                                if !is_orchard_host && turnaround_ms > 0.0 {
                                    engine.record_rtt(turnaround_ms);
                                }
                            }
                            if let Err(error) = dispatch_tx.send((current_w, current_h, rects)) {
                                tracing::debug!(?error, "dispatch_tx.send failed");
                            }
                        }

                        if !header_barrier_sent || resized_in_frame || raw_encoding.is_some() {
                            let barrier = FrameBarrier {
                                width: current_w,
                                height: current_h,
                                counts_as_reply: !header_barrier_sent,
                                full_refresh: resized_in_frame,
                                resized: resized_in_frame,
                                frame_encoding: raw_encoding,
                                dirty_bounds,
                            };
                            if frame_barrier_tx.send(barrier).is_err() {
                                tracing::debug!(mac_id = %read_mac_id, "Writer task ended; stopping reader loop");
                                break;
                            }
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
                        let fps = engine.metrics.stream_fps;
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
            if let Err(error) = cmd_tx_clone.send(SessionCommand::Disconnect).await {
                tracing::debug!(?error, "cmd_tx_clone.send failed");
            }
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

#[cfg(test)]
mod tests {
    use super::{parse_lossless_settle_delay, parse_pipeline_depth};
    use tokio::time::Duration;

    #[test]
    fn pipeline_depth_defaults_and_clamps() {
        // Unset / unparseable -> the tuned default of 2.
        assert_eq!(parse_pipeline_depth(None), 2);
        assert_eq!(parse_pipeline_depth(Some("  ")), 2);
        assert_eq!(parse_pipeline_depth(Some("abc")), 2);
        // Explicit values pass through within the safe window.
        assert_eq!(parse_pipeline_depth(Some("1")), 1);
        assert_eq!(parse_pipeline_depth(Some("3")), 3);
        assert_eq!(parse_pipeline_depth(Some("4")), 4);
        // Out-of-range values clamp rather than panic or starve the socket.
        assert_eq!(parse_pipeline_depth(Some("0")), 1);
        assert_eq!(parse_pipeline_depth(Some("99")), 4);
    }

    #[test]
    fn lossless_settle_delay_defaults_and_clamps() {
        assert_eq!(
            parse_lossless_settle_delay(None),
            Duration::from_millis(400)
        );
        assert_eq!(
            parse_lossless_settle_delay(Some("bogus")),
            Duration::from_millis(400)
        );
        assert_eq!(
            parse_lossless_settle_delay(Some("250")),
            Duration::from_millis(250)
        );
        assert_eq!(
            parse_lossless_settle_delay(Some("10")),
            Duration::from_millis(60)
        );
        assert_eq!(
            parse_lossless_settle_delay(Some("90000")),
            Duration::from_millis(5_000)
        );
    }
}
