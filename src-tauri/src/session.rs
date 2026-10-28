//! Asynchronous background session tasks for each connected Mac Mini.

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::sync::mpsc;
use tokio::time::{Duration, interval};
use tokio_util::sync::CancellationToken;

use orchardpane_mac_input_bridge::KeyAction;
use orchardpane_orchard_stream::StreamEngine;
use orchardpane_rfb_protocol::decoder::{CursorShape, DecodedUpdate};
use orchardpane_rfb_protocol::{
    Credentials, DirtyRect, OrchardWireControl, RfbError, ServerEvent, ServerInit, connect_split,
};

/// How long to wait for in-flight replies to drain before sending the lossless
/// settle repaint anyway. Apple's host holds incremental requests while idle, so
/// waiting for a fully empty window can block refinement forever.
const SETTLE_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);

/// How long to wait for the settle repaint to complete before unblocking the
/// request window again.
const SETTLE_WAIT_TIMEOUT: Duration = Duration::from_millis(1500);

/// How long a session task may take to observe cancellation before it is
/// aborted. Cancellation is cooperative; this is the fallback for a task stuck
/// in a driver call that does not return.
const TASK_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Bounded capacity of the decoded-rect queue between the RFB reader and the
/// task that hands frames to the WebView.
///
/// Full-channel policy: **backpressure**. Decoded rectangles are deltas against
/// the canvas, so dropping or coalescing them would corrupt the visible image;
/// the reader therefore waits for a free slot. While it waits it is not reading
/// the TCP socket, so the host's send window closes and it naturally issues
/// fewer `FramebufferUpdateRequest`s. Four batches is about 60-250 ms of frames
/// at 15-60 fps, which is enough to absorb a janky WebView frame without
/// stalling the socket for long.
const FRAME_DISPATCH_CAPACITY: usize = 4;

/// Bounded capacity of the reader-to-writer frame-barrier queue.
///
/// Full-channel policy: **coalesce**. Barriers only carry accounting and the
/// latest geometry/encoding, so when the writer falls behind every extra
/// barrier is folded into a single pending slot instead of growing memory.
/// Merging keeps reply accounting exact by summing `replies`, and lets the
/// newest geometry win.
const FRAME_BARRIER_CAPACITY: usize = 16;

/// Maximum reassembled size of one multicast frame.
///
/// A frame arrives as a sequence of groups; the partial buffer is dropped once
/// it exceeds this cap so a malformed or hostile broadcast cannot grow memory
/// without bound.
const MAX_MULTICAST_FRAME_BYTES: usize = 32 * 1024 * 1024;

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
    /// How many outstanding `FramebufferUpdateRequest`s this barrier answers.
    /// A count rather than a flag so that coalescing barriers on a full queue
    /// keeps the request-window accounting exact.
    replies: u32,
    full_refresh: bool,
    resized: bool,
    frame_encoding: Option<i32>,
    dirty_bounds: Option<(u16, u16, u16, u16)>,
}

impl FrameBarrier {
    /// Folds a newer barrier into this one when the queue is full: the newest
    /// geometry and encoding win, reply accounting and repaint requests add up.
    fn coalesce(&mut self, newer: Self) {
        self.width = newer.width;
        self.height = newer.height;
        self.replies = self.replies.saturating_add(newer.replies);
        self.full_refresh |= newer.full_refresh;
        self.resized |= newer.resized;
        if newer.frame_encoding.is_some() {
            self.frame_encoding = newer.frame_encoding;
        }
        if newer.dirty_bounds.is_some() {
            self.dirty_bounds = newer.dirty_bounds;
        }
    }
}

/// A batch of decoded dirty rectangles tagged with the framebuffer geometry.
type FrameBatch = (u16, u16, Vec<DirtyRect>);

/// Writer-facing frame-barrier queue with an explicit full-queue policy.
///
/// The queue is a bounded `mpsc` channel plus one coalescing slot. `send` never
/// awaits, so it is safe to call from the reader's synchronous frame-header
/// callback; when the channel is full the barrier is merged into the slot and
/// the writer is woken through a `Notify`.
#[derive(Debug)]
struct FrameBarrierQueue {
    tx: mpsc::Sender<FrameBarrier>,
    pending: std::sync::Mutex<Option<FrameBarrier>>,
    notify: tokio::sync::Notify,
}

impl FrameBarrierQueue {
    fn new() -> (Self, mpsc::Receiver<FrameBarrier>) {
        let (tx, rx) = mpsc::channel(FRAME_BARRIER_CAPACITY);
        (
            Self {
                tx,
                pending: std::sync::Mutex::new(None),
                notify: tokio::sync::Notify::new(),
            },
            rx,
        )
    }

    /// Queues a barrier without waiting. Returns false once the writer task has
    /// gone away, so the reader can stop.
    fn send(&self, barrier: FrameBarrier) -> bool {
        match self.tx.try_send(barrier) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(barrier)) => {
                {
                    let mut pending = self
                        .pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match pending.as_mut() {
                        Some(queued) => queued.coalesce(barrier),
                        None => *pending = Some(barrier),
                    }
                }
                self.notify.notify_one();
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    fn take_pending(&self) -> Option<FrameBarrier> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Awaits the next barrier: the coalesced overflow first, then the channel.
    /// Returns `None` only when the sender side is gone.
    async fn next(&self, rx: &mut mpsc::Receiver<FrameBarrier>) -> Option<FrameBarrier> {
        loop {
            if let Some(barrier) = self.take_pending() {
                return Some(barrier);
            }
            tokio::select! {
                barrier = rx.recv() => return barrier,
                () = self.notify.notified() => {}
            }
        }
    }
}

/// Hands a decoded batch to the dispatcher task, applying backpressure.
///
/// Full-channel policy: the send waits, so a slow WebView stalls this reader
/// instead of growing memory (see [`FRAME_DISPATCH_CAPACITY`]). Returns false
/// when the session was cancelled or the dispatcher has exited, in which case
/// the reader must stop rather than wait forever on a wedged consumer.
async fn send_frame_batch(
    tx: &mpsc::Sender<FrameBatch>,
    cancel: &CancellationToken,
    batch: FrameBatch,
) -> bool {
    tokio::select! {
        biased;
        () = cancel.cancelled() => false,
        result = tx.send(batch) => result.is_ok(),
    }
}

/// Owns every task spawned for one session together with the token that stops
/// them, so teardown is cancel → join with a timeout → abort.
#[derive(Debug)]
struct SessionTasks {
    cancel: CancellationToken,
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl SessionTasks {
    fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            handles: Vec::new(),
        }
    }

    fn token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    fn push(&mut self, handle: tokio::task::JoinHandle<()>) {
        self.handles.push(handle);
    }

    /// Cancels every task, then waits [`TASK_SHUTDOWN_TIMEOUT`] for each one and
    /// aborts whatever is still running.
    async fn shutdown(&mut self) {
        self.cancel.cancel();
        for mut handle in self.handles.drain(..) {
            if tokio::time::timeout(TASK_SHUTDOWN_TIMEOUT, &mut handle)
                .await
                .is_err()
            {
                tracing::warn!(
                    timeout_ms = TASK_SHUTDOWN_TIMEOUT.as_millis(),
                    "Session task ignored cancellation; aborting"
                );
                handle.abort();
            }
        }
    }
}

impl Drop for SessionTasks {
    fn drop(&mut self) {
        // A handle dropped without an explicit shutdown must still stop its
        // tasks: cancelling here makes every task exit on its next poll.
        self.cancel.cancel();
    }
}

/// Joins one multicast receiver: clears the shared "broadcasting" flag, cancels
/// the receiver, waits [`TASK_SHUTDOWN_TIMEOUT`] and aborts it if it is stuck.
async fn stop_multicast_receiver(
    cancel: &mut Option<CancellationToken>,
    task: &mut Option<tokio::task::JoinHandle<()>>,
    running: &std::sync::atomic::AtomicBool,
) {
    running.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Some(token) = cancel.take() {
        token.cancel();
    }
    if let Some(mut handle) = task.take()
        && tokio::time::timeout(TASK_SHUTDOWN_TIMEOUT, &mut handle)
            .await
            .is_err()
    {
        tracing::warn!(
            timeout_ms = TASK_SHUTDOWN_TIMEOUT.as_millis(),
            "Multicast receiver ignored cancellation; aborting"
        );
        handle.abort();
    }
}

/// Receives a multicast screen broadcast until `cancel` fires.
///
/// Every await point is either the cancellation token or the socket read, so
/// stopping the broadcast never waits on an idle network.
async fn run_multicast_receiver(
    port: u16,
    cancel: CancellationToken,
    running: Arc<std::sync::atomic::AtomicBool>,
    channels: FrameChannels,
    engine: Arc<Mutex<StreamEngine>>,
) {
    let mut receiver = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            running.store(false, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        joined = orchardpane_orchard_stream::MulticastReceiver::join(port) => match joined {
            Ok(receiver) => receiver,
            Err(error) => {
                tracing::warn!(%error, "Failed to join multicast screen broadcast");
                running.store(false, std::sync::atomic::Ordering::SeqCst);
                return;
            }
        },
    };
    tracing::info!(
        port,
        "Joined multicast screen broadcast; listening for frames"
    );

    let mut buf = vec![0u8; 65536];
    let mut frame_payload = Vec::new();
    // Set when the current frame overflowed the cap. The rest of its groups are
    // skipped until the last one, so reassembly restarts cleanly.
    let mut discarding = false;
    loop {
        let packet = tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            packet = receiver.recv_packet(&mut buf) => packet,
        };
        match packet {
            Ok(Some((_group_id, group_data, is_last_group))) => {
                if !discarding {
                    if frame_payload.len() + group_data.len() > MAX_MULTICAST_FRAME_BYTES {
                        tracing::warn!(
                            limit = MAX_MULTICAST_FRAME_BYTES,
                            "Multicast frame exceeded the size cap; dropping it"
                        );
                        discarding = true;
                    } else {
                        frame_payload.extend_from_slice(&group_data);
                    }
                }
                if is_last_group {
                    if !discarding && !frame_payload.is_empty() {
                        let payload_len = frame_payload.len();
                        {
                            let mut eng = engine.lock().await;
                            eng.record_incoming_frame(payload_len, 0.5, 1);
                        }
                        // Returns the receiver count; zero is normal with no viewers.
                        broadcast_frame(&channels, std::mem::take(&mut frame_payload)).await;
                    }
                    frame_payload.clear();
                    discarding = false;
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "Multicast receive packet error");
            }
        }
    }
    running.store(false, std::sync::atomic::Ordering::SeqCst);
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
    /// Cancels every task belonging to this session.
    cancel: CancellationToken,
    /// Set before cancelling so the reader does not report a peer-side
    /// disconnect for a session the UI tore down on purpose.
    local_disconnect: Arc<std::sync::atomic::AtomicBool>,
    /// Join handles for this session's tasks; held so teardown can join them.
    tasks: Mutex<SessionTasks>,
}

impl std::fmt::Debug for MacSessionHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSessionHandle")
            .field("server_init", &self.server_init)
            .finish_non_exhaustive()
    }
}

impl MacSessionHandle {
    /// Cancels every task, joins them (aborting stragglers), and marks the
    /// disconnect as local so the UI is not told the remote peer went away.
    pub(crate) async fn shutdown(&self) {
        self.local_disconnect
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.cancel.cancel();
        self.tasks.lock().await.shutdown().await;
    }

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
        let (barrier_queue, mut frame_barrier_rx) = FrameBarrierQueue::new();
        let barrier_queue = Arc::new(barrier_queue);
        let mut tasks = SessionTasks::new();
        let cancel = tasks.token();
        let cancel_writer = cancel.clone();
        let cancel_reader = cancel.clone();
        let write_mac_id = mac_id.clone();
        let read_mac_id = mac_id;
        let cmd_tx_clone = cmd_tx.clone();
        let app_reader = app.clone();
        let frame_channels: FrameChannels = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let reader_channels = Arc::clone(&frame_channels);
        let engine_reader = Arc::clone(&stream_engine);
        let mcast_channels = Arc::clone(&frame_channels);
        let mcast_engine = Arc::clone(&stream_engine);
        let reader_barrier_queue = Arc::clone(&barrier_queue);
        let mcast_running_writer = Arc::new(std::sync::atomic::AtomicBool::new(false));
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

        let writer_task = tokio::spawn(async move {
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
            // The multicast receiver is owned by this task: it is cancelled and
            // joined when the broadcast mode is left and when the session ends.
            let mut mcast_task: Option<tokio::task::JoinHandle<()>> = None;
            let mut mcast_cancel: Option<CancellationToken> = None;
            loop {
                tokio::select! {
                    () = cancel_writer.cancelled() => {
                        tracing::debug!(mac_id = %write_mac_id, "Session cancelled; stopping RFB writer");
                        break;
                    }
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
                                    let token = CancellationToken::new();
                                    mcast_cancel = Some(token.clone());
                                    mcast_task = Some(tokio::spawn(run_multicast_receiver(
                                        orchardpane_orchard_stream::MULTICAST_PORT,
                                        token,
                                        Arc::clone(&mcast_running_writer),
                                        Arc::clone(&mcast_channels),
                                        Arc::clone(&mcast_engine),
                                    )));
                                } else if !is_mcast {
                                    stop_multicast_receiver(
                                        &mut mcast_cancel,
                                        &mut mcast_task,
                                        &mcast_running_writer,
                                    )
                                    .await;
                                }

                                if let Err(e) = writer.send_orchard_control(&OrchardWireControl::SetQualityMode { mode }).await {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send SetQualityMode control");
                                }
                            }
                            SessionCommand::SwitchDisplay(display_id) => {
                                if is_orchard_host
                                    && let Err(e) = writer.send_orchard_control(&OrchardWireControl::SwitchDisplay { display_id }).await
                                {
                                    tracing::warn!(mac_id = %write_mac_id, error = %e, "Failed to send OrchardWireControl::SwitchDisplay");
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
                    Some(barrier) = barrier_queue.next(&mut frame_barrier_rx) => {
                        last_progress = tokio::time::Instant::now();
                        writer.width = barrier.width;
                        writer.height = barrier.height;
                        pending_full_refresh |= barrier.full_refresh;

                        if is_apple_server
                            && barrier.resized
                            && let Err(error) = writer
                                .send_auto_framebuffer_update(0, 0, writer.width, writer.height)
                                .await
                        {
                            tracing::warn!(?error, "writer.send_auto_framebuffer_update failed");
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
                                && let Some((x0, y0, x1, y1)) = barrier.dirty_bounds
                            {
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

                        if barrier.replies > 0 {
                            outstanding_requests = outstanding_requests.saturating_sub(barrier.replies);
                        }
                        // Top the request window back up. With the default
                        // depth of one this is the historical lockstep; with a
                        // larger window the client keeps several incremental
                        // requests in flight so the server can overlap encode
                        // with the network RTT instead of idling between
                        // frames.
                        let slot_freed = barrier.replies > 0 || lossless_settle_completed;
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
            // The writer owns the multicast subscription: leaving broadcast
            // mode (including by cancellation) must tear the receiver down.
            stop_multicast_receiver(&mut mcast_cancel, &mut mcast_task, &mcast_running_writer)
                .await;
        });

        let (dispatch_tx, mut dispatch_rx) = mpsc::channel::<FrameBatch>(FRAME_DISPATCH_CAPACITY);
        let dispatch_channels = Arc::clone(&reader_channels);
        let dispatch_app = app_reader.clone();
        let dispatch_mac_id = read_mac_id.clone();
        let cancel_dispatch = cancel_reader.clone();
        let dispatcher_task = tokio::spawn(async move {
            while let Some((mut frame_w, mut frame_h, mut rects)) = tokio::select! {
                biased;
                () = cancel_dispatch.cancelled() => None,
                batch = dispatch_rx.recv() => batch,
            } {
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
                        if delivered == 0
                            && let Err(error) = dispatch_app.emit(
                                "mac-frame-update",
                                FrameBatchPayload {
                                    mac_id: dispatch_mac_id.clone(),
                                    rects,
                                },
                            )
                        {
                            tracing::debug!(?error, "dispatch_app.emit failed");
                        }
                        frame_w = next_w;
                        frame_h = next_h;
                        rects = next_rects;
                    }
                }
                let packed =
                    orchardpane_rfb_protocol::pack_binary_frame_batch(frame_w, frame_h, &rects);
                let delivered = broadcast_frame(&dispatch_channels, packed).await;
                if delivered == 0
                    && let Err(e) = dispatch_app.emit(
                        "mac-frame-update",
                        FrameBatchPayload {
                            mac_id: dispatch_mac_id.clone(),
                            rects,
                        },
                    )
                {
                    tracing::warn!(mac_id = %dispatch_mac_id, error = %e, "Failed to emit mac-frame-update");
                }
            }
        });

        let reader_task = tokio::spawn(async move {
            let mut current_w = server_init.width;
            let mut current_h = server_init.height;
            let mut last_wire_bytes = 0u64;
            loop {
                let mut frame_decode_start: Option<std::time::Instant> = None;
                let mut header_barrier_sent = false;
                let barrier_tx_header = Arc::clone(&reader_barrier_queue);
                let header_w = current_w;
                let header_h = current_h;
                let event = tokio::select! {
                    biased;
                    () = cancel_reader.cancelled() => {
                        tracing::debug!(mac_id = %read_mac_id, "Session cancelled; stopping RFB reader");
                        break;
                    }
                    event = async {
                        reader
                            .read_next_event_pipelined(|| {
                                frame_decode_start = Some(std::time::Instant::now());
                                // Pipeline the next incremental FramebufferUpdateRequest
                                // immediately upon receiving the frame header so network
                                // RTT overlaps with rectangle decompression.
                                header_barrier_sent = barrier_tx_header
                                    .send(FrameBarrier {
                                        width: header_w,
                                        height: header_h,
                                        replies: 1,
                                        full_refresh: false,
                                        resized: false,
                                        frame_encoding: None,
                                        dirty_bounds: None,
                                    });
                            })
                            .await
                    } => match event {
                        Ok(event) => event,
                        Err(e) => {
                            if local_disconnect_reader.load(std::sync::atomic::Ordering::SeqCst) {
                                tracing::debug!(mac_id = %read_mac_id, error = %e, "RFB reader loop ended after local disconnect");
                            } else {
                                tracing::warn!(mac_id = %read_mac_id, error = %e, "RFB reader loop ended with error");
                            }
                            break;
                        }
                    },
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
                            #[expect(
                                clippy::cast_precision_loss,
                                reason = "metrics intentionally convert integers to floating point"
                            )]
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
                            if !send_frame_batch(
                                &dispatch_tx,
                                &cancel_reader,
                                (current_w, current_h, rects),
                            )
                            .await
                            {
                                tracing::debug!(
                                    mac_id = %read_mac_id,
                                    "Frame dispatcher gone or session cancelled; stopping reader loop"
                                );
                                break;
                            }
                        }

                        if !header_barrier_sent || resized_in_frame || raw_encoding.is_some() {
                            let barrier = FrameBarrier {
                                width: current_w,
                                height: current_h,
                                replies: u32::from(!header_barrier_sent),
                                full_refresh: resized_in_frame,
                                resized: resized_in_frame,
                                frame_encoding: raw_encoding,
                                dirty_bounds,
                            };
                            if !reader_barrier_queue.send(barrier) {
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
                        #[expect(
                            clippy::cast_precision_loss,
                            reason = "metrics intentionally convert integers to floating point"
                        )]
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

        tasks.push(writer_task);
        tasks.push(dispatcher_task);
        tasks.push(reader_task);

        Ok(Self {
            server_init,
            cmd_tx,
            frame_channels,
            stream_engine,
            cancel,
            local_disconnect,
            tasks: Mutex::new(tasks),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FRAME_BARRIER_CAPACITY, FRAME_DISPATCH_CAPACITY, FrameBarrier, FrameBarrierQueue,
        FrameBatch, SessionTasks, parse_lossless_settle_delay, parse_pipeline_depth,
        send_frame_batch,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use tokio::sync::mpsc;
    use tokio::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn barrier(replies: u32, width: u16, height: u16, encoding: Option<i32>) -> FrameBarrier {
        FrameBarrier {
            width,
            height,
            replies,
            full_refresh: false,
            resized: false,
            frame_encoding: encoding,
            dirty_bounds: None,
        }
    }

    #[tokio::test]
    async fn dispatch_blocks_when_full_and_recovers() {
        let (tx, mut rx) = mpsc::channel::<FrameBatch>(FRAME_DISPATCH_CAPACITY);
        let cancel = CancellationToken::new();
        for _ in 0..FRAME_DISPATCH_CAPACITY {
            assert!(send_frame_batch(&tx, &cancel, (1, 1, Vec::new())).await);
        }

        let blocked = tokio::spawn({
            let tx = tx.clone();
            let cancel = cancel.clone();
            async move { send_frame_batch(&tx, &cancel, (2, 2, Vec::new())).await }
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            !blocked.is_finished(),
            "a full dispatch channel must stall the reader instead of dropping or growing"
        );

        let first_batch = rx.recv().await;
        assert!(
            matches!(&first_batch, Some((1, 1, rects)) if rects.is_empty()),
            "expected a queued batch, got {first_batch:?}"
        );
        let resumed = tokio::time::timeout(Duration::from_secs(1), blocked).await;
        assert!(
            matches!(resumed, Ok(Ok(true))),
            "send must resume once a slot frees, got {resumed:?}"
        );
        // The resumed batch is appended behind the batches that were already
        // queued; ordering of already-decoded rectangles is preserved.
        for expected in [1u16, 1, 1, 2] {
            let batch = rx.recv().await;
            assert_eq!(batch.map(|(width, _, _)| width), Some(expected));
        }
    }

    #[tokio::test]
    async fn dispatch_send_stops_on_cancel_while_full() {
        let (tx, _rx) = mpsc::channel::<FrameBatch>(FRAME_DISPATCH_CAPACITY);
        let cancel = CancellationToken::new();
        for _ in 0..FRAME_DISPATCH_CAPACITY {
            assert!(send_frame_batch(&tx, &cancel, (1, 1, Vec::new())).await);
        }

        let blocked = tokio::spawn({
            let tx = tx.clone();
            let cancel = cancel.clone();
            async move { send_frame_batch(&tx, &cancel, (2, 2, Vec::new())).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel.cancel();
        let cancelled = tokio::time::timeout(Duration::from_secs(1), blocked).await;
        assert!(
            matches!(cancelled, Ok(Ok(false))),
            "cancellation must unblock a reader waiting on a full channel, got {cancelled:?}"
        );
    }

    #[tokio::test]
    async fn barrier_queue_coalesces_overflow_and_keeps_accounting() {
        let (queue, mut rx) = FrameBarrierQueue::new();
        for _ in 0..FRAME_BARRIER_CAPACITY {
            assert!(queue.send(barrier(1, 100, 100, None)));
        }

        // Every overflow barrier is folded into the single pending slot.
        assert!(queue.send(barrier(2, 640, 480, Some(6))));
        assert!(queue.send(barrier(3, 800, 600, Some(0x3ea))));
        assert!(queue.send(barrier(0, 1024, 768, None)));

        // The pending barrier is delivered before the queued ones, and carries
        // the coalesced accounting and newest geometry.
        let first = queue.next(&mut rx).await;
        assert!(
            matches!(
                &first,
                Some(barrier)
                    if barrier.replies == 5
                        && barrier.width == 1024
                        && barrier.height == 768
                        && barrier.frame_encoding == Some(0x3ea)
            ),
            "coalesced barrier must keep exact accounting, got {first:?}"
        );
        assert!(
            queue.take_pending().is_none(),
            "pending slot must be consumed exactly once"
        );
        for _ in 0..FRAME_BARRIER_CAPACITY {
            let queued = rx.try_recv();
            assert!(matches!(queued, Ok(barrier) if barrier.replies == 1));
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn session_tasks_cancel_and_abort_on_shutdown() {
        let mut tasks = SessionTasks::new();
        let token = tasks.token();
        let observed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&observed);
        tasks.push(tokio::spawn(async move {
            token.cancelled().await;
            flag.store(true, Ordering::SeqCst);
        }));
        // A task that ignores cancellation must be aborted, not awaited forever.
        tasks.push(tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
        }));

        let shutdown = tokio::time::timeout(Duration::from_secs(2), tasks.shutdown()).await;
        assert!(
            shutdown.is_ok(),
            "shutdown must bound how long a stubborn task can delay teardown"
        );
        assert!(
            observed.load(Ordering::SeqCst),
            "tasks must observe cancellation"
        );
    }

    #[tokio::test]
    async fn session_tasks_release_sockets_on_shutdown() {
        // Rebuilding a session binds the same multicast/socket ports again; a
        // task that never exits would keep them occupied and break reconnect.
        for _ in 0..50 {
            let bound = tokio::net::UdpSocket::bind("127.0.0.1:0").await;
            assert!(bound.is_ok(), "bind an ephemeral socket");
            let Ok(socket) = bound else { continue };
            let Some(port) = socket.local_addr().ok().map(|address| address.port()) else {
                continue;
            };
            let mut tasks = SessionTasks::new();
            let token = tasks.token();
            tasks.push(tokio::spawn(async move {
                let _socket = socket;
                token.cancelled().await;
            }));

            tasks.shutdown().await;
            let rebound = tokio::net::UdpSocket::bind(("127.0.0.1", port)).await;
            assert!(
                rebound.is_ok(),
                "port {port} was not released after shutdown: {rebound:?}"
            );
        }
    }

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
