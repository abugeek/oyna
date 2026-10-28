//! Client for the OrchardStream Video v1 protocol spoken by the macOS host
//! (`macos-host/`). Frames are H.264 or HEVC Annex-B access units and are
//! forwarded to the webview as a packed binary message that `StreamView.tsx`
//! feeds straight into WebCodecs.
//!
//! Wire format: see `macos-host/PROTOCOL.md`.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use orchardpane_mac_input_bridge::MacInputBridge;
use orchardpane_pairing::{PairingError, PairingKey, open_paired, open_paired_v2};
use orchardpane_transport::codec::{self, Codec};
use orchardpane_transport::latency::{
    LatencySnapshot, LatencyWindow, Sampler, Stage, StagePercentiles,
};
use orchardpane_transport::opv1::{self, PacketType};
use orchardpane_transport::{
    AUDIO_ENCODING_OPUS, AudioDatagram, AudioJitter, CompletedFrame, FrameReorderer,
    HELLO_ACK_UPLINK_OFFSET, HELLO_SESSION_KEYS, NackPolicy, Receiver, ReleasedAudio, SESSION_KEYS,
    SESSION_NONCE_LEN, UPLINK_NACK, encode_feedback, encode_nack,
};
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;

const TYPE_HELLO: u8 = PacketType::Hello.wire_id();
const TYPE_ACK: u8 = PacketType::HelloAck.wire_id();
const TYPE_VIDEO: u8 = PacketType::Video.wire_id();
const TYPE_MOUSE: u8 = PacketType::Mouse.wire_id();
const TYPE_KEY: u8 = PacketType::Key.wire_id();
const TYPE_CONTROL: u8 = PacketType::Control.wire_id();
const TYPE_PING: u8 = PacketType::Ping.wire_id();
const TYPE_PONG: u8 = PacketType::Pong.wire_id();
const TYPE_NACK: u8 = PacketType::Nack.wire_id();
const TYPE_FEEDBACK: u8 = PacketType::Feedback.wire_id();
const TYPE_TIMING: u8 = PacketType::Timing.wire_id();
const TYPE_CAPABILITIES: u8 = PacketType::Capabilities.wire_id();
const TYPE_AUDIO: u8 = PacketType::Audio.wire_id();
const TYPE_CLIPBOARD: u8 = PacketType::Clipboard.wire_id();
const TYPE_NOTICE: u8 = PacketType::Notice.wire_id();
const TYPE_GAMEPAD: u8 = PacketType::Gamepad.wire_id();

const CONTROL_CAPABILITIES: u8 = 20;
const CONTROL_AUDIO: u8 = 21;
const CONTROL_CLIPBOARD_READ: u8 = 23;
const CLIPBOARD_LIMIT: usize = 65_536;
const CAPABILITIES_LIMIT: usize = 32_768;
const NOTICE_LIMIT: usize = 2_048;

const HELLO_FLAG_MATCH_REFRESH: u8 = 0x01;
const HELLO_FLAG_UDP: u8 = 0x02;

const UDP_RECEIVE_BUFFER: usize = 2_048;
const UDP_LOSS_ENV: &str = "ORCHARDSTREAM_UDP_LOSS_PERCENT";
const NACK_TICK: Duration = Duration::from_millis(2);
const FEEDBACK_TICK: Duration = Duration::from_millis(100);
const UDP_REORDER_GRACE: Duration = Duration::from_millis(12);
/// Longest silence tolerated from the peer before a session is torn down.
///
/// The client sends a `TYPE_PING` every second and every host answers with a
/// `TYPE_PONG` over the same TCP connection, so twenty seconds of complete
/// silence means the peer or the path is gone. Without this deadline a
/// half-open TCP connection (sleep, VPN flap, host crash) left the reader
/// blocked forever and the UI showing a frozen last frame.
const PEER_IDLE_TIMEOUT: Duration = Duration::from_secs(20);

/// Longest a single queued packet may take to reach the socket before the
/// writer gives up on the connection.
const STREAM_WRITE_TIMEOUT: Duration = Duration::from_secs(10);

/// How long stream tasks may take to observe cancellation before they are
/// aborted.
const CONNECTION_SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(500);

/// Delay before the second copy of a sealed UDP NACK. Uplink loss is bursty,
/// so each NACK goes out twice 5-10 ms apart; the host drops whichever copy
/// arrives second as a replay.
const UPLINK_RESEND_DELAY: Duration = Duration::from_millis(6);

/// Messages handed to the webview share a one-byte kind tag.
///
/// Video: `[1][flags][reserved u16][pts_us u64][annex-b bytes]`.
/// Audio: `[2][0][0][0]` followed by the OPV1 type-13 payload.
/// Clipboard: `[3][0][0][0]` followed by UTF-8.
/// Notice: `[4][0][0][0]` followed by UTF-8.
/// Capabilities: `[5][0][0][0]` followed by host-feature JSON.
/// OPV2 Opus frame: `[6][channels][0][0][pts_us u64][lost_before u32]
/// [sample_rate u32]` followed by one Opus packet, in sequence order.
const VIDEO_MESSAGE_KIND: u8 = 1;
const AUDIO_MESSAGE_KIND: u8 = 2;
const CLIPBOARD_MESSAGE_KIND: u8 = 3;
const NOTICE_MESSAGE_KIND: u8 = 4;
const CAPABILITIES_MESSAGE_KIND: u8 = 5;
const OPUS_FRAME_MESSAGE_KIND: u8 = 6;
const OPUS_FRAME_HEADER: usize = 20;

/// Control 21 values (see PROTOCOL.md "Opus audio negotiation").
const AUDIO_OFF: u32 = 0;
const AUDIO_PCM: u32 = 1;
const AUDIO_OPUS: u32 = 2;

/// Audio negotiation for one connection.
///
/// The webview says whether audio is on and whether WebCodecs decodes Opus;
/// the host says (in capabilities) whether it encodes Opus. Opus is asked for
/// only when both are true, so older hosts and older webviews keep PCM.
#[derive(Debug, Default)]
struct AudioNegotiation {
    enabled: bool,
    client_opus: bool,
    host_opus: bool,
    /// Last control 21 value sent, so repeated calls do not resend it.
    sent: Option<u32>,
}

impl AudioNegotiation {
    const fn value(&self) -> u32 {
        audio_control_value(self.enabled, self.client_opus, self.host_opus)
    }

    /// The value to send now, if it differs from the last one sent.
    fn pending(&mut self) -> Option<u32> {
        let value = self.value();
        if self.sent == Some(value) {
            return None;
        }
        self.sent = Some(value);
        Some(value)
    }
}

type AudioHandle = Arc<StdMutex<AudioNegotiation>>;

const fn audio_control_value(enabled: bool, client_opus: bool, host_opus: bool) -> u32 {
    if !enabled {
        AUDIO_OFF
    } else if client_opus && host_opus {
        AUDIO_OPUS
    } else {
        AUDIO_PCM
    }
}

/// Whether capabilities JSON lists `"opus"` in `audioCodecs`. Absent or
/// malformed lists mean PCM only.
fn host_lists_opus(capabilities: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(capabilities)
        .ok()
        .and_then(|value| {
            value
                .get("audioCodecs")?
                .as_array()
                .map(|codecs| codecs.iter().any(|codec| codec.as_str() == Some("opus")))
        })
        .unwrap_or(false)
}

/// Packs a frame released by the audio jitter buffer for the webview.
fn opus_frame_message(released: &ReleasedAudio, sample_rate: u32, channels: u8) -> Vec<u8> {
    let frame = &released.frame;
    let mut message = Vec::with_capacity(OPUS_FRAME_HEADER + frame.data.len());
    message.extend_from_slice(&[OPUS_FRAME_MESSAGE_KIND, channels, 0, 0]);
    message.extend_from_slice(&frame.pts_us.to_be_bytes());
    message.extend_from_slice(&released.lost_before.to_be_bytes());
    message.extend_from_slice(&sample_rate.to_be_bytes());
    message.extend_from_slice(&frame.data);
    message
}

/// OPV2 audio datagrams in, sequence-ordered Opus frames out.
#[derive(Debug, Default)]
struct UdpAudio {
    jitter: AudioJitter,
    sample_rate: u32,
    channels: u8,
}

impl UdpAudio {
    fn push(&mut self, datagram: &AudioDatagram, now: Instant) {
        if datagram.encoding != AUDIO_ENCODING_OPUS {
            return;
        }
        self.sample_rate = datagram.sample_rate;
        self.channels = datagram.channels;
        self.jitter.push(&datagram.frames, now);
    }

    fn messages(&mut self, now: Instant) -> Vec<Vec<u8>> {
        let (rate, channels) = if self.sample_rate == 0 {
            (48_000, 2)
        } else {
            (self.sample_rate, self.channels)
        };
        self.jitter
            .pop(now)
            .iter()
            .map(|released| opus_frame_message(released, rate, channels))
            .collect()
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamInfo {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub display_id: u32,
    pub point_width: f32,
    pub point_height: f32,
    /// Host ack byte 21: pointer events are in desktop points (Windows) rather
    /// than in video pixels (macOS).
    pub pointer_in_points: bool,
    pub codec: String,
    pub transport: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamMetricsSnapshot {
    pub rtt_ms: f64,
    pub encode_ms: f64,
    pub transit_ms: f64,
    pub capture_age_ms: f64,
    pub rtt_p95_ms: f64,
    pub encode_p95_ms: f64,
    pub transit_p95_ms: f64,
    pub capture_age_p95_ms: f64,
    /// Aggregate packet loss since this session opened, in percent.
    pub packet_loss_pct: f64,
    /// p95 of the per-report loss percentages, in percent. This exposes short
    /// bursts that an aggregate average would hide.
    pub packet_loss_p95_pct: f64,
    /// Per-stage percentiles for the last aggregation window. `source` is
    /// `"host"` for stages measured on the other machine (shown as estimates)
    /// and `"viewer"` for stages measured here.
    pub stages: Vec<StageSnapshot>,
    /// Length of the window these stage percentiles cover, in milliseconds.
    pub window_ms: u64,
}

/// One stage in the telemetry overlay. Names match
/// `docs/design/latency-budget.md` and the Swift/Kotlin implementations.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StageSnapshot {
    pub stage: &'static str,
    pub p50_us: u32,
    pub p95_us: u32,
    pub p99_us: u32,
    pub samples: u64,
    /// True when the clock domain differs from this viewer's.
    pub estimated: bool,
    pub source: &'static str,
}

impl StageSnapshot {
    fn new(stage: Stage, values: StagePercentiles, source: &'static str, estimated: bool) -> Self {
        Self {
            stage: stage.name(),
            p50_us: values.p50_us,
            p95_us: values.p95_us,
            p99_us: values.p99_us,
            samples: values.samples,
            estimated,
            source,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct TimingSample {
    pts_us: u32,
    capture_host_us: u64,
    send_host_us: u64,
    /// Host per-frame stage durations when the payload carried them.
    host_stages: Option<[u32; 3]>,
}

const METRIC_WINDOW: usize = 256;
const LOSS_WINDOW: usize = 64;

#[derive(Debug, Default)]
struct StreamMetricsState {
    offset_us: i64,
    rtt_us: u64,
    best_rtt_us: u64,
    encode_us: u32,
    transit_us: u32,
    capture_age_us: u32,
    pending: HashMap<u32, TimingSample>,
    recent_receipts: HashMap<u32, u64>,
    rtt_samples: VecDeque<u32>,
    encode_samples: VecDeque<u32>,
    transit_samples: VecDeque<u32>,
    capture_age_samples: VecDeque<u32>,
    received_packets: u64,
    lost_packets: u64,
    loss_samples_centipercent: VecDeque<u32>,
    /// Viewer-side stages (recv, reassemble, decode, present), rotated when
    /// the UI polls the snapshot.
    stages: LatencyWindow,
    /// Last one-second window published by the host in a timing packet.
    host_window: LatencySnapshot,
    /// Decides which frames get the (allocating) tracing event.
    sampler: Sampler,
}

fn push_metric(window: &mut VecDeque<u32>, value: u32) {
    if window.len() == METRIC_WINDOW {
        window.pop_front();
    }
    window.push_back(value);
}

fn p95_of(values: &VecDeque<u32>) -> u32 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u32> = values.iter().copied().collect();
    sorted.sort_unstable();
    sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]
}

impl StreamMetricsState {
    fn record_pong(
        &mut self,
        client_send_us: u64,
        host_recv_us: u64,
        host_send_us: u64,
        client_recv_us: u64,
    ) {
        let rtt_us = client_recv_us.saturating_sub(client_send_us);
        self.rtt_us = rtt_us;
        push_metric(
            &mut self.rtt_samples,
            u32::try_from(rtt_us).unwrap_or(u32::MAX),
        );
        if self.best_rtt_us == 0 || rtt_us <= self.best_rtt_us {
            self.best_rtt_us = rtt_us;
            let host_span = i128::from(host_recv_us) - i128::from(client_send_us);
            let client_span = i128::from(host_send_us) - i128::from(client_recv_us);
            let offset = i128::midpoint(host_span, client_span);
            self.offset_us = i64::try_from(offset).unwrap_or(0);
        }
    }

    /// Records one receiver interval. The transport report resets per call, so
    /// the aggregate loss ratio is accumulated here for the overlay.
    fn record_receiver_report(&mut self, received_packets: u32, lost_packets: u32) {
        let received = u64::from(received_packets);
        let lost = u64::from(lost_packets);
        self.received_packets = self.received_packets.saturating_add(received);
        self.lost_packets = self.lost_packets.saturating_add(lost);
        let total = received.saturating_add(lost);
        let centipercent = lost
            .saturating_mul(10_000)
            .checked_div(total)
            .map_or(0, |value| u32::try_from(value).unwrap_or(u32::MAX));
        if self.loss_samples_centipercent.len() == LOSS_WINDOW {
            self.loss_samples_centipercent.pop_front();
        }
        self.loss_samples_centipercent.push_back(centipercent);
    }

    fn record_timing(&mut self, sample: TimingSample) {
        if let Some(receipt_us) = self.recent_receipts.get(&sample.pts_us).copied() {
            self.compute(sample, receipt_us);
        } else {
            self.pending.insert(sample.pts_us, sample);
            while self.pending.len() > 16 {
                if let Some(key) = self.pending.keys().next().copied() {
                    self.pending.remove(&key);
                }
            }
        }
    }

    fn record_receipt(&mut self, pts_us: u32, receipt_us: u64) {
        self.recent_receipts.insert(pts_us, receipt_us);
        while self.recent_receipts.len() > 256 {
            if let Some(key) = self.recent_receipts.keys().next().copied() {
                self.recent_receipts.remove(&key);
            }
        }
        if let Some(sample) = self.pending.remove(&pts_us) {
            self.compute(sample, receipt_us);
        }
    }

    /// Records one viewer-measured stage duration for the current window.
    fn record_viewer_stage(&mut self, stage: Stage, micros: u32) {
        self.stages.record(stage, micros);
    }

    /// Replaces the host window with the one-second percentiles the host sent.
    fn record_host_window(&mut self, stages: [StagePercentiles; 3], samples: u64) {
        let mut snapshot = LatencySnapshot {
            window_ms: 1_000,
            ..LatencySnapshot::default()
        };
        for (stage, values) in [Stage::Capture, Stage::Encode, Stage::Send]
            .into_iter()
            .zip(stages)
        {
            if let Some(slot) = snapshot.stages.get_mut(stage.index()) {
                *slot = StagePercentiles { samples, ..values };
            }
        }
        self.host_window = snapshot;
    }

    fn compute(&mut self, sample: TimingSample, receipt_us: u64) {
        if self.best_rtt_us == 0 {
            return;
        }
        let send_client_us = i128::from(sample.send_host_us) - i128::from(self.offset_us);
        let capture_client_us = i128::from(sample.capture_host_us) - i128::from(self.offset_us);
        let receipt = i128::from(receipt_us);
        if receipt < send_client_us {
            return;
        }
        self.transit_us = u32::try_from(receipt - send_client_us).unwrap_or(u32::MAX);
        self.capture_age_us =
            u32::try_from((receipt - capture_client_us).max(0)).unwrap_or(u32::MAX);
        self.encode_us = sample.host_stages.map_or_else(
            || {
                u32::try_from(sample.send_host_us.saturating_sub(sample.capture_host_us))
                    .unwrap_or(u32::MAX)
            },
            |stages| stages[1],
        );
        push_metric(&mut self.transit_samples, self.transit_us);
        push_metric(&mut self.capture_age_samples, self.capture_age_us);
        push_metric(&mut self.encode_samples, self.encode_us);
        if self.sampler.should_sample() {
            tracing::debug!(
                target: "orchardpane::latency",
                pts_us = sample.pts_us,
                capture_us = sample.host_stages.map_or(0, |stages| stages[0]),
                encode_us = self.encode_us,
                send_us = sample.host_stages.map_or(0, |stages| stages[2]),
                transit_us = self.transit_us,
                "viewer frame stages"
            );
        }
    }

    #[expect(
        clippy::cast_precision_loss,
        reason = "metrics intentionally convert integers to floating point"
    )]
    fn snapshot(&mut self) -> StreamMetricsSnapshot {
        let total_packets = self.received_packets.saturating_add(self.lost_packets);
        let packet_loss_pct = if total_packets == 0 {
            0.0
        } else {
            self.lost_packets as f64 * 100.0 / total_packets as f64
        };
        let packet_loss_p95_pct = f64::from(p95_of(&self.loss_samples_centipercent)) / 100.0;
        let local = self.stages.take_snapshot(1_000);
        let host =
            |stage: Stage| StageSnapshot::new(stage, self.host_window.stage(stage), "host", true);
        let viewer = |stage: Stage| StageSnapshot::new(stage, local.stage(stage), "viewer", false);
        let stages = vec![
            host(Stage::Capture),
            host(Stage::Encode),
            host(Stage::Send),
            viewer(Stage::Recv),
            viewer(Stage::Reassemble),
            viewer(Stage::Decode),
            viewer(Stage::Present),
        ];
        StreamMetricsSnapshot {
            rtt_ms: self.rtt_us as f64 / 1_000.0,
            encode_ms: f64::from(self.encode_us) / 1_000.0,
            transit_ms: f64::from(self.transit_us) / 1_000.0,
            capture_age_ms: f64::from(self.capture_age_us) / 1_000.0,
            rtt_p95_ms: f64::from(p95_of(&self.rtt_samples)) / 1_000.0,
            encode_p95_ms: f64::from(p95_of(&self.encode_samples)) / 1_000.0,
            transit_p95_ms: f64::from(p95_of(&self.transit_samples)) / 1_000.0,
            capture_age_p95_ms: f64::from(p95_of(&self.capture_age_samples)) / 1_000.0,
            packet_loss_pct,
            packet_loss_p95_pct,
            stages,
            window_ms: 1_000,
        }
    }
}

type MetricsHandle = Arc<StdMutex<StreamMetricsState>>;

/// Runtime-selected transport: plain TCP for legacy hosts or pinned TLS 1.3.
trait ClientStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ClientStream for T {}

type BoxedStream = Box<dyn ClientStream>;
type BoxedReadHalf = ReadHalf<BoxedStream>;
type BoxedWriteHalf = WriteHalf<BoxedStream>;

/// One open stream and every task that feeds it.
///
/// Teardown is always the same three steps — cancel, join with a timeout,
/// abort the stragglers — so it lives in [`Connection::shutdown`] instead of
/// being repeated (and forgotten) at each call site.
struct Connection {
    tx: mpsc::Sender<Vec<u8>>,
    audio: AudioHandle,
    metrics: MetricsHandle,
    /// Stops the writer, the TCP reader, the UDP reader and the clock.
    cancel: CancellationToken,
    /// Writer, reader(s) and clock, joined on teardown.
    tasks: Vec<JoinHandle<()>>,
}

impl Connection {
    async fn shutdown(mut self) {
        self.cancel.cancel();
        for mut handle in self.tasks.drain(..) {
            if tokio::time::timeout(CONNECTION_SHUTDOWN_TIMEOUT, &mut handle)
                .await
                .is_err()
            {
                tracing::warn!(
                    timeout_ms = CONNECTION_SHUTDOWN_TIMEOUT.as_millis(),
                    "Stream task ignored cancellation; aborting"
                );
                handle.abort();
            }
        }
        // Dropping `tx` after the tasks have stopped releases the writer queue.
    }
}

/// Stream id used by the full-screen OrchardStream overlay. Only this stream may
/// use the process-wide native video presenter; tiles use WebCodecs.
const DEFAULT_STREAM: &str = "default";

fn stream_key(stream_id: Option<String>) -> String {
    stream_id
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| DEFAULT_STREAM.to_string())
}

#[derive(Debug)]
struct ActiveStreamHost {
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct StreamManager {
    inner: Mutex<HashMap<String, Connection>>,
    windows_host: std::sync::Mutex<Option<ActiveStreamHost>>,
}

impl std::fmt::Debug for StreamManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamManager")
            .field(
                "windows_host_running",
                &self.windows_host.lock().is_ok_and(|g| g.is_some()),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for StreamManager {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.windows_host.lock()
            && let Some(host) = guard.take()
        {
            if let Err(error) = host.shutdown_tx.send(true) {
                tracing::debug!(%error, "windows host already stopped");
            }
            host.task.abort();
        }
    }
}

fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    match opv1::encode_packet(PacketType::from_wire(kind), flags, payload) {
        Ok(frame) => frame,
        Err(error) => {
            // Internal payloads are bounded; an oversized one is dropped rather
            // than sent with a partial header (the writer treats empty as a
            // no-op).
            tracing::error!(
                kind,
                length = payload.len(),
                %error,
                "dropping an OPV1 packet that does not fit the wire limit"
            );
            Vec::new()
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn hello_packet(
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    codec: u8,
    quality_percent: u8,
    flags: u8,
    udp_port: Option<u16>,
    udp_session: u32,
    codec_mask: Option<u8>,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(if udp_port.is_some() { 22 } else { 16 });
    payload.extend_from_slice(&1u16.to_be_bytes()); // protocol version
    payload.push(codec); // 1 = H.264 Annex-B, 2 = HEVC Annex-B, 3 = AV1 OBUs
    payload.push(if udp_port.is_some() {
        flags | HELLO_FLAG_UDP
    } else {
        flags
    });
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&fps.to_be_bytes());
    payload.extend_from_slice(&bitrate_kbps.to_be_bytes());
    // Optional v1 trailing byte: 0 = host default, otherwise 50...95.
    payload.push(quality_percent.min(95));
    if let Some(port) = udp_port {
        payload.extend_from_slice(&port.to_be_bytes());
        payload.extend_from_slice(&udp_session.to_be_bytes());
    }
    // Optional trailing codec mask (see `orchardpane_transport::codec`). Older
    // hosts ignore it and honour the desired-codec byte.
    if let Some(mask) = codec_mask {
        payload.push(mask);
    }
    packet(TYPE_HELLO, 0, &payload)
}

fn codec_name(id: u8) -> &'static str {
    match id {
        codec::WIRE_AV1 => "av1",
        codec::WIRE_HEVC => "hevc",
        _ => "h264",
    }
}

static CLIENT_CLOCK_ORIGIN: OnceLock<Instant> = OnceLock::new();

fn client_monotonic_us() -> u64 {
    let origin = CLIENT_CLOCK_ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// Converts a measured duration to whole microseconds, saturating.
fn micros_u32(duration: Duration) -> u32 {
    u32::try_from(duration.as_micros()).unwrap_or(u32::MAX)
}

fn ping_packet(client_send_us: u64) -> Vec<u8> {
    packet(TYPE_PING, 0, &client_send_us.to_be_bytes())
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn handle_metrics_packet(metrics: &MetricsHandle, kind: u8, payload: &[u8]) -> bool {
    match kind {
        TYPE_PONG if payload.len() >= 24 => {
            let (Some(client_send), Some(host_recv), Some(host_send)) = (
                read_u64(payload, 0),
                read_u64(payload, 8),
                read_u64(payload, 16),
            ) else {
                return true;
            };
            let client_recv = client_monotonic_us();
            metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_pong(client_send, host_recv, host_send, client_recv);
            true
        }
        TYPE_TIMING if payload.len() >= 24 => {
            let (Some(pts_us), Some(capture_host_us), Some(send_host_us)) = (
                read_u32(payload, 0),
                read_u64(payload, 4),
                read_u64(payload, 12),
            ) else {
                return true;
            };
            let host_stages = if payload.len() >= 40 {
                match (
                    read_u32(payload, 24),
                    read_u32(payload, 28),
                    read_u32(payload, 32),
                ) {
                    (Some(capture_us), Some(encode_us), Some(send_us)) => {
                        Some([capture_us, encode_us, send_us])
                    }
                    _ => None,
                }
            } else {
                None
            };
            let mut state = metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if payload.len() >= 80 {
                let mut window = [StagePercentiles::default(); 3];
                for (index, slot) in window.iter_mut().enumerate() {
                    let base = 40 + index * 12;
                    let (Some(p50), Some(p95), Some(p99)) = (
                        read_u32(payload, base),
                        read_u32(payload, base + 4),
                        read_u32(payload, base + 8),
                    ) else {
                        continue;
                    };
                    *slot = StagePercentiles {
                        p50_us: p50,
                        p95_us: p95,
                        p99_us: p99,
                        samples: 0,
                    };
                }
                let samples = u64::from(read_u32(payload, 76).unwrap_or(0));
                state.record_host_window(window, samples);
            }
            state.record_timing(TimingSample {
                pts_us,
                capture_host_us,
                send_host_us,
                host_stages,
            });
            true
        }
        _ => false,
    }
}

struct ParsedAck {
    info: StreamInfo,
    udp: bool,
    /// UDP source port of the host sender. The client punches this port from
    /// the same socket that carries media so NAT/AP return state is opened.
    udp_source_port: u16,
    /// The host reads sealed NACK datagrams on `udp_source_port`
    /// (hello-ack byte 24 bit 0). Older hosts send a 24-byte ACK.
    uplink_nack: bool,
    /// The host's per-session key nonce (hello-ack byte 24 bit 1, then 16 bytes).
    session_nonce: Option<[u8; SESSION_NONCE_LEN]>,
}

fn parse_ack(payload: &[u8]) -> Result<ParsedAck, String> {
    if payload.len() < 20 {
        return Err(format!("short hello ack ({} bytes)", payload.len()));
    }
    let status = payload[0];
    if status != 0 {
        let reason = match status {
            1 => "the host is already streaming to another client",
            2 => "the host could not start the requested codec",
            _ => "the host rejected the request",
        };
        return Err(reason.to_string());
    }
    let width = u16::from_be_bytes([payload[2], payload[3]]);
    let height = u16::from_be_bytes([payload[4], payload[5]]);
    let fps = u16::from_be_bytes([payload[6], payload[7]]);
    let display_id = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let point_width = f32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let point_height = f32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);
    let udp = payload.get(20).copied() == Some(1);
    let udp_source_port = if udp && payload.len() >= 24 {
        u16::from_be_bytes([payload[22], payload[23]])
    } else {
        0
    };
    let uplink_nack = udp_source_port != 0
        && payload
            .get(HELLO_ACK_UPLINK_OFFSET)
            .is_some_and(|flags| flags & UPLINK_NACK != 0);

    let session_nonce = if udp_source_port != 0
        && payload
            .get(HELLO_ACK_UPLINK_OFFSET)
            .is_some_and(|flags| flags & SESSION_KEYS != 0)
    {
        let start = HELLO_ACK_UPLINK_OFFSET + 1;
        let bytes = payload
            .get(start..start + SESSION_NONCE_LEN)
            .ok_or_else(|| "hello ack announces session keys but carries no nonce".to_string())?;
        let mut nonce = [0u8; SESSION_NONCE_LEN];
        nonce.copy_from_slice(bytes);
        Some(nonce)
    } else {
        None
    };

    Ok(ParsedAck {
        info: StreamInfo {
            width,
            height,
            fps,
            display_id,
            point_width,
            point_height,
            pointer_in_points: payload.get(21).copied() == Some(1),
            codec: codec_name(payload[1]).to_string(),
            transport: if udp { "udp" } else { "tcp" }.to_string(),
        },
        udp,
        udp_source_port,
        uplink_nack,
        session_nonce,
    })
}

/// Sends a one-byte punch from the client's media socket to the host sender.
///
/// Without this, some NATs and wireless APs drop the first unsolicited
/// host-to-client datagram. Sending before the host starts streaming makes the
/// return path look like a reply to an existing flow.
async fn send_udp_punch(socket: &UdpSocket, host: SocketAddr) -> Result<(), String> {
    for _ in 0..3 {
        socket
            .send_to(&[0u8], host)
            .await
            .map_err(|error| format!("UDP punch to {host}: {error}"))?;
    }
    Ok(())
}

async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(u8, Vec<u8>, u32), String> {
    let mut header_bytes = [0u8; opv1::HEADER_SIZE];
    reader
        .read_exact(&mut header_bytes)
        .await
        .map_err(|e| format!("read header: {e}"))?;
    let header = opv1::decode_header(&header_bytes)
        .map_err(|error| format!("host sent an invalid OPV1 frame: {error}"))?;
    let length = header
        .payload_len_usize()
        .map_err(|error| format!("host sent an invalid OPV1 frame: {error}"))?;
    let payload_start = Instant::now();
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("read payload: {e}"))?;
    let recv_us = u32::try_from(payload_start.elapsed().as_micros()).unwrap_or(u32::MAX);
    Ok((header.kind.wire_id(), payload, recv_us))
}

/// Outcome of one bounded peer read.
#[derive(Debug)]
enum PeerRead {
    Packet(u8, Vec<u8>, u32),
    /// No byte arrived within the idle deadline.
    Idle,
    Cancelled,
}

/// Reads one packet with an idle deadline and cancellation.
///
/// Every await on the peer's socket goes through this helper so a silent or
/// half-open connection can never block a reader task forever.
async fn read_packet_bounded<R: AsyncRead + Unpin>(
    reader: &mut R,
    cancel: &CancellationToken,
    idle: Duration,
) -> Result<PeerRead, String> {
    let read = tokio::time::timeout(idle, read_packet(reader));
    tokio::select! {
        biased;
        () = cancel.cancelled() => Ok(PeerRead::Cancelled),
        result = read => match result {
            Ok(Ok((kind, payload, recv_us))) => Ok(PeerRead::Packet(kind, payload, recv_us)),
            Ok(Err(error)) => Err(error),
            Err(_elapsed) => Ok(PeerRead::Idle),
        },
    }
}

fn mouse_packet(x: u16, y: u16, buttons: u8, action: u8, scroll_x: i16, scroll_y: i16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&scroll_x.to_be_bytes());
    payload.extend_from_slice(&scroll_y.to_be_bytes());
    packet(TYPE_MOUSE, 0, &payload)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn gamepad_packet(
    id: u8,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(13);
    payload.push(id);
    payload.extend_from_slice(&buttons.to_be_bytes());
    payload.push(left_trigger);
    payload.push(right_trigger);
    payload.extend_from_slice(&left_stick_x.to_be_bytes());
    payload.extend_from_slice(&left_stick_y.to_be_bytes());
    payload.extend_from_slice(&right_stick_x.to_be_bytes());
    payload.extend_from_slice(&right_stick_y.to_be_bytes());
    packet(TYPE_GAMEPAD, 0, &payload)
}

fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(u8::from(down));
    payload.push(0);
    payload.extend_from_slice(&keysym.to_be_bytes());
    packet(TYPE_KEY, 0, &payload)
}

fn control_packet(command: u8, value: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(5);
    payload.push(command);
    payload.extend_from_slice(&value.to_be_bytes());
    packet(TYPE_CONTROL, 0, &payload)
}

async fn enqueue(manager: &StreamManager, stream_id: Option<String>, packet: Vec<u8>) {
    let key = stream_key(stream_id);
    let guard = manager.inner.lock().await;
    if let Some(connection) = guard.get(&key) {
        // Input must never block the UI thread; a short bound keeps a wedged
        // socket from freezing pointer movement.
        if let Err(error) =
            tokio::time::timeout(Duration::from_millis(500), connection.tx.send(packet)).await
        {
            tracing::debug!(?error, "tokio::time::timeout failed");
        }
    }
}

struct UdpSession {
    socket: UdpSocket,
    session_id: u32,
    media_token: Option<[u8; 32]>,
    /// Per-session key nonce from the hello ack; `None` keys media from the token alone.
    session_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Host sender address for sealed NACK datagrams. Set only for paired
    /// sessions whose host advertised the uplink; otherwise NACKs use TCP.
    uplink_target: Option<SocketAddr>,
}

/// Sends sealed NACKs from the media socket, each twice.
struct UplinkNacks {
    target: SocketAddr,
    resends: VecDeque<(Instant, Vec<u8>)>,
}

impl UplinkNacks {
    fn new(target: SocketAddr) -> Self {
        Self {
            target,
            resends: VecDeque::new(),
        }
    }

    /// Seals and sends one encoded NACK. Returns false when it must go over
    /// TCP instead: the receiver declined to seal it (unpaired, or the
    /// uplink stopped getting answers) or the socket refused the datagram.
    async fn send(
        &mut self,
        socket: &UdpSocket,
        receiver: &mut Receiver,
        encoded: &[u8],
        now: Instant,
    ) -> bool {
        let Some(sealed) = receiver.seal_uplink_nack(encoded, now) else {
            return false;
        };
        if !self.send_datagram(socket, &sealed).await {
            return false;
        }
        if self.resends.len() < 128 {
            self.resends.push_back((now + UPLINK_RESEND_DELAY, sealed));
        }
        true
    }

    /// Sends the second copies that are due.
    async fn flush(&mut self, socket: &UdpSocket, now: Instant) {
        while self.resends.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, datagram)) = self.resends.pop_front() {
                self.send_datagram(socket, &datagram).await;
            }
        }
    }

    async fn send_datagram(&self, socket: &UdpSocket, datagram: &[u8]) -> bool {
        match socket.send_to(datagram, self.target).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(%error, target = %self.target, "OPV2 UDP NACK send failed; using TCP");
                false
            }
        }
    }
}

struct OpenedSession {
    info: StreamInfo,
    read_half: BoxedReadHalf,
    write_half: BoxedWriteHalf,
    udp: Option<UdpSession>,
}

#[derive(Clone, Copy)]
struct StreamRequest {
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    codec: u8,
    /// Codecs the client offers; `None` sends a legacy single-codec hello.
    codec_mask: Option<u8>,
    quality_percent: u8,
    flags: u8,
    udp: bool,
}

enum OpenFailure {
    /// The host answered `.unsupported`, so another codec may work.
    Unsupported(Option<PairingKey>),
    /// The host only speaks OPA1; the caller must ask the user first.
    LegacyRequired,
    Message(String),
}

/// Stable machine-readable prefix for the legacy-consent error.
pub(crate) const LEGACY_PAIRING_REQUIRED_PREFIX: &str = "legacy_pairing_required:";

fn legacy_pairing_required_message(address: &str) -> String {
    format!(
        "{LEGACY_PAIRING_REQUIRED_PREFIX} {address} may only support legacy pairing; \
         ask the user before allowing legacy pairing"
    )
}

/// A pairing credential plus the caller's explicit legacy choice.
struct PairingAttempt<'a> {
    key: &'a PairingKey,
    /// The original PIN text, required for OPA2 PIN enrolment.
    pin: Option<&'a str>,
    /// Set only after the user explicitly consented to legacy pairing.
    allow_legacy: bool,
}

fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

async fn open_session(
    address: &str,
    request: &StreamRequest,
    pairing: Option<&PairingAttempt<'_>>,
    client_id: &str,
) -> Result<OpenedSession, OpenFailure> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| OpenFailure::Message(format!("connect to {address}: timed out")))?
        .map_err(|e| OpenFailure::Message(format!("connect to {address}: {e}")))?;
    stream
        .set_nodelay(true)
        .map_err(|e| OpenFailure::Message(format!("set TCP_NODELAY: {e}")))?;
    // Keep the peer address before TLS/split; it is the destination for the
    // UDP punch when the host advertises its sender source port.
    let udp_peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());

    // Pinned TLS is authenticated before the first OPV1 byte. Paired OPV2
    // datagrams are sealed with a key derived from the pairing token.
    let (stream, paired_key): (BoxedStream, Option<PairingKey>) = if let Some(pairing) = pairing {
        if pairing.key.is_pin() {
            if pairing.allow_legacy {
                let tls =
                    tokio::time::timeout(Duration::from_secs(15), open_paired(stream, pairing.key))
                        .await
                        .map_err(|_| {
                            OpenFailure::Message(format!("TLS pairing with {address}: timed out"))
                        })?
                        .map_err(|error| {
                            OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
                        })?;
                (Box::new(tls), None)
            } else {
                let pin = pairing.pin.ok_or_else(|| {
                    OpenFailure::Message("PIN pairing is missing the PIN text".to_string())
                })?;
                match tokio::time::timeout(
                    Duration::from_secs(15),
                    open_paired_v2(stream, pin, client_id),
                )
                .await
                {
                    Ok(Ok((tls, key))) => {
                        let saved_address = address.to_string();
                        let saved_code = key.encode();
                        let saved = tauri::async_runtime::spawn_blocking(move || {
                            crate::storage::save_pairing_code(&saved_address, &saved_code)
                        })
                        .await;
                        match saved {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => {
                                return Err(OpenFailure::Message(format!(
                                    "store pairing code in keychain: {error}"
                                )));
                            }
                            Err(error) => {
                                return Err(OpenFailure::Message(format!(
                                    "pairing save task failed: {error}"
                                )));
                            }
                        }
                        (Box::new(tls), Some(key))
                    }
                    Ok(Err(PairingError::LegacyRejected)) => {
                        return Err(OpenFailure::LegacyRequired);
                    }
                    Ok(Err(error)) => {
                        return Err(OpenFailure::Message(format!(
                            "PAKE pairing with {address}: {error}"
                        )));
                    }
                    Err(_) => {
                        return Err(OpenFailure::Message(format!(
                            "PAKE pairing with {address}: timed out"
                        )));
                    }
                }
            }
        } else {
            let tls =
                tokio::time::timeout(Duration::from_secs(15), open_paired(stream, pairing.key))
                    .await
                    .map_err(|_| {
                        OpenFailure::Message(format!("TLS pairing with {address}: timed out"))
                    })?
                    .map_err(|error| {
                        OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
                    })?;
            (Box::new(tls), None)
        }
    } else {
        (Box::new(stream), None)
    };
    let has_pairing = paired_key.is_some() || pairing.is_some();
    let media_token = paired_key
        .as_ref()
        .or_else(|| pairing.map(|pairing| pairing.key))
        .map(|key| *key.token());

    let use_udp = request.udp;
    let mut udp_socket = None;
    let mut udp_session_id = 0;
    let mut udp_port = None;
    if use_udp {
        let socket = UdpSocket::bind(("0.0.0.0", 0))
            .await
            .map_err(|e| OpenFailure::Message(format!("bind UDP: {e}")))?;
        let port = socket
            .local_addr()
            .map_err(|e| OpenFailure::Message(format!("read UDP address: {e}")))?
            .port();
        udp_session_id = new_session_id();
        udp_port = Some(port);
        udp_socket = Some(socket);
    }

    let (mut read_half, mut write_half) = tokio::io::split(stream);
    write_half
        .write_all(&hello_packet(
            request.width,
            request.height,
            request.fps,
            request.bitrate_kbps,
            request.codec,
            request.quality_percent,
            // A paired UDP session asks the host for per-session media keys.
            request.flags
                | if has_pairing && udp_port.is_some() {
                    HELLO_SESSION_KEYS
                } else {
                    0
                },
            udp_port,
            udp_session_id,
            request.codec_mask,
        ))
        .await
        .map_err(|e| OpenFailure::Message(format!("send hello: {e}")))?;

    // The host may still be starting ScreenCaptureKit (or waiting for the user
    // to answer the Screen Recording prompt), so give the handshake room.
    let (kind, payload, _recv_us) =
        tokio::time::timeout(Duration::from_secs(30), read_packet(&mut read_half))
            .await
            .map_err(|_| OpenFailure::Message(format!("{address} did not answer the handshake")))?
            .map_err(OpenFailure::Message)?;
    if kind != TYPE_ACK {
        return Err(OpenFailure::Message(format!(
            "expected hello ack, got packet type {kind}"
        )));
    }
    if payload.first() == Some(&2) {
        return Err(OpenFailure::Unsupported(paired_key));
    }
    let parsed = parse_ack(&payload).map_err(OpenFailure::Message)?;
    let udp = if parsed.udp {
        if let (Some(socket), Some(peer_ip), Some(source_port)) = (
            udp_socket.as_ref(),
            udp_peer_ip,
            (parsed.udp_source_port != 0).then_some(parsed.udp_source_port),
        ) {
            let target = SocketAddr::new(peer_ip, source_port);
            if let Err(error) = send_udp_punch(socket, target).await {
                // The media path can still work when the host is local or the
                // punch is unnecessary; keep the session and let UDP decide.
                tracing::warn!(%error, "UDP punch failed");
            } else {
                tracing::info!(%target, "UDP punch sent from the media socket");
            }
        }
        // Uplink datagrams are always sealed, so only paired sessions use it.
        let uplink_target = match (media_token.is_some() && parsed.uplink_nack, udp_peer_ip) {
            (true, Some(peer_ip)) => Some(SocketAddr::new(peer_ip, parsed.udp_source_port)),
            _ => None,
        };
        if let Some(target) = uplink_target {
            tracing::info!(%target, "OPV2 NACKs use the authenticated UDP uplink");
        }
        udp_socket.map(|socket| UdpSession {
            socket,
            session_id: udp_session_id,
            media_token,
            session_nonce: media_token.and(parsed.session_nonce),
            uplink_target,
        })
    } else {
        None
    };
    let mut info = parsed.info;
    if let Some(udp) = &udp {
        info.transport = if udp.media_token.is_some() {
            "tls+udp".to_string()
        } else {
            "udp".to_string()
        };
    } else if has_pairing {
        info.transport = "tls".to_string();
    } else {
        info.transport = "tcp".to_string();
    }
    Ok(OpenedSession {
        info,
        read_half,
        write_half,
        udp,
    })
}

/// Opens a session, stepping down AV1 -> HEVC -> H.264 when the host rejects
/// the requested codec (an older host does not know AV1, a Mac may have no
/// HEVC encoder, or the operator pinned the host to H.264).
async fn open_with_fallback(
    address: &str,
    request: &StreamRequest,
    pairing: Option<&PairingAttempt<'_>>,
    client_id: &str,
) -> Result<OpenedSession, String> {
    let mut key = pairing.map(|pairing| pairing.key.clone());
    let mut allow_legacy = pairing.is_some_and(|pairing| pairing.allow_legacy);
    let pin = pairing.and_then(|pairing| pairing.pin);
    let mut attempt = *request;
    loop {
        let attempt_pairing = key.as_ref().map(|key| PairingAttempt {
            key,
            pin,
            allow_legacy,
        });
        match open_session(address, &attempt, attempt_pairing.as_ref(), client_id).await {
            Ok(session) => return Ok(session),
            Err(OpenFailure::Unsupported(new_key)) => {
                if let Some(new_key) = new_key {
                    // The PIN was consumed by the OPA2 enrolment. Retry with the
                    // long-term token, not with the PIN.
                    key = Some(new_key);
                    allow_legacy = false;
                }
                let offered = attempt
                    .codec_mask
                    .unwrap_or_else(|| Codec::from_wire(attempt.codec).map_or(0, Codec::mask_bit));
                let Some((codec, mask)) = codec::fallback_after_reject(offered, attempt.codec)
                else {
                    return Err("the host rejected the stream request".to_string());
                };
                tracing::info!(
                    %address,
                    rejected = codec_name(attempt.codec),
                    retry = codec_name(codec),
                    "host rejected the codec; retrying"
                );
                attempt = StreamRequest {
                    codec,
                    codec_mask: Some(mask),
                    ..attempt
                };
            }
            Err(OpenFailure::LegacyRequired) => {
                return Err(legacy_pairing_required_message(address));
            }
            Err(OpenFailure::Message(message)) => return Err(message),
        }
    }
}

#[derive(Debug, Default)]
struct PtsUnwrapper {
    last: u32,
    epoch: u64,
    started: bool,
}

impl PtsUnwrapper {
    fn unwrap(&mut self, pts_us: u32) -> u64 {
        if !self.started {
            self.started = true;
            self.last = pts_us;
            return u64::from(pts_us);
        }
        if pts_us < self.last && self.last - pts_us > u32::MAX / 2 {
            self.epoch = self.epoch.saturating_add(1 << 32);
        }
        self.last = pts_us;
        self.epoch + u64::from(pts_us)
    }
}

fn frame_message(frame: &CompletedFrame, pts_us: u64) -> Vec<u8> {
    let mut message = Vec::with_capacity(12 + frame.data.len());
    message.push(VIDEO_MESSAGE_KIND);
    message.push(u8::from(frame.keyframe));
    message.extend_from_slice(&[0, 0]);
    message.extend_from_slice(&pts_us.to_be_bytes());
    message.extend_from_slice(&frame.data);
    message
}

fn emit_frames(
    on_frame: &Channel<InvokeResponseBody>,
    unwrapper: &mut PtsUnwrapper,
    frames: Vec<CompletedFrame>,
    native: bool,
) {
    for frame in frames {
        let pts = unwrapper.unwrap(frame.pts_us);
        // Native presentation bypasses WebCodecs entirely. The frame is copied
        // into the AVSampleBufferDisplayLayer queue before this call returns.
        if native && crate::native_video::push_frame(&frame.data, pts, frame.keyframe) {
            continue;
        }
        if let Err(error) = on_frame.send(InvokeResponseBody::Raw(frame_message(&frame, pts))) {
            tracing::debug!(?error, "on_frame.send failed");
        }
    }
}

fn request_keyframe(tx: &mpsc::Sender<Vec<u8>>) {
    if let Err(error) = tx.try_send(control_packet(1, 0)) {
        tracing::debug!(?error, "tx.try_send failed");
    }
}

/// Records the host's audio codecs and renegotiates if Opus became possible.
fn note_capabilities(audio: &AudioHandle, tx: &mpsc::Sender<Vec<u8>>, payload: &[u8]) {
    let host_opus = host_lists_opus(payload);
    let pending = {
        let mut state = audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.host_opus = host_opus;
        // Only renegotiate once the webview has chosen; its first
        // set_orchard_audio call sends the initial value.
        if state.sent.is_some() {
            state.pending()
        } else {
            None
        }
    };
    if let Some(value) = pending {
        tracing::info!(value, host_opus, "renegotiating host audio");
        if let Err(error) = tx.try_send(control_packet(CONTROL_AUDIO, value)) {
            tracing::warn!(%error, "could not queue the audio control");
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn spawn_tcp_reader(
    app: AppHandle,
    mut read_half: BoxedReadHalf,
    on_frame: Option<Channel<InvokeResponseBody>>,
    metrics: MetricsHandle,
    audio: AudioHandle,
    tx: mpsc::Sender<Vec<u8>>,
    video_over_tcp: bool,
    stream_id: String,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    let native = stream_id == DEFAULT_STREAM;
    tokio::spawn(async move {
        let mut first_packet = true;
        let mut logged_audio = false;
        loop {
            let (kind, payload, recv_us) =
                match read_packet_bounded(&mut read_half, &cancel, PEER_IDLE_TIMEOUT).await {
                    Ok(PeerRead::Packet(kind, payload, recv_us)) => (kind, payload, recv_us),
                    Ok(PeerRead::Idle) => {
                        crate::app_log::append(&format!(
                            "tcp reader saw no packets for {}s; closing session",
                            PEER_IDLE_TIMEOUT.as_secs()
                        ));
                        break;
                    }
                    Ok(PeerRead::Cancelled) => break,
                    Err(error) => {
                        crate::app_log::append(&format!("tcp reader stopped: {error}"));
                        break;
                    }
                };
            if first_packet {
                crate::app_log::append(&format!(
                    "tcp reader first packet kind={kind} len={}",
                    payload.len()
                ));
                first_packet = false;
            }
            if handle_metrics_packet(&metrics, kind, &payload) {
                continue;
            }
            let Some(on_frame) = on_frame.as_ref() else {
                continue;
            };
            if kind == TYPE_VIDEO {
                if !video_over_tcp || payload.len() < 12 {
                    continue;
                }
                let pts = u64::from_be_bytes([
                    payload[0], payload[1], payload[2], payload[3], payload[4], payload[5],
                    payload[6], payload[7],
                ]);
                let flags = payload[8];
                {
                    let mut state = metrics
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    state.record_viewer_stage(Stage::Recv, recv_us);
                    state.record_receipt(u32::try_from(pts).unwrap_or(0), client_monotonic_us());
                }

                // In native mode the compressed access unit goes straight to
                // the native presenter; the webview channel stays idle.
                if native && crate::native_video::push_frame(&payload[12..], pts, flags & 1 != 0) {
                    continue;
                }

                let mut message = Vec::with_capacity(12 + payload.len() - 12);
                message.push(VIDEO_MESSAGE_KIND);
                message.push(flags);
                message.extend_from_slice(&[0, 0]);
                message.extend_from_slice(&pts.to_be_bytes());
                message.extend_from_slice(&payload[12..]);

                if let Err(error) = on_frame.send(InvokeResponseBody::Raw(message)) {
                    crate::app_log::append(&format!("tcp reader video channel closed: {error}"));
                    break;
                }
                continue;
            }

            let (message_kind, limit) = match kind {
                TYPE_AUDIO => (AUDIO_MESSAGE_KIND, 256 * 1024),
                TYPE_CLIPBOARD => (CLIPBOARD_MESSAGE_KIND, CLIPBOARD_LIMIT),
                TYPE_NOTICE => (NOTICE_MESSAGE_KIND, NOTICE_LIMIT),
                TYPE_CAPABILITIES => (CAPABILITIES_MESSAGE_KIND, CAPABILITIES_LIMIT),
                _ => continue,
            };
            if payload.len() > limit {
                tracing::warn!(
                    kind,
                    length = payload.len(),
                    "ignoring oversized host message"
                );
                continue;
            }
            if kind == TYPE_CAPABILITIES {
                note_capabilities(&audio, &tx, &payload);
            }
            if kind == TYPE_AUDIO && !logged_audio {
                let rate = read_u32(&payload, 8).unwrap_or(0);
                let encoding = payload.get(13).copied().unwrap_or(0);
                crate::app_log::append(&format!(
                    "tcp reader first audio len={} rate={rate} encoding={encoding}",
                    payload.len()
                ));
                logged_audio = true;
            }
            let mut message = Vec::with_capacity(4 + payload.len());
            message.extend_from_slice(&[message_kind, 0, 0, 0]);
            message.extend_from_slice(&payload);
            if on_frame.send(InvokeResponseBody::Raw(message)).is_err() {
                crate::app_log::append("tcp reader message channel closed");
                break;
            }
        }
        if let Err(error) = app.emit("orchard-stream-closed", stream_id.as_str()) {
            tracing::debug!(?error, "app.emit failed");
        }
    })
}

#[derive(Debug)]
struct LossInjector {
    percent: u32,
    state: u32,
}

impl LossInjector {
    fn from_env() -> Self {
        let percent = std::env::var(UDP_LOSS_ENV)
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .unwrap_or(0)
            .min(100);
        if percent > 0 {
            tracing::warn!(percent, "UDP loss injection enabled for receiver testing");
        }
        Self {
            percent,
            state: 0x1234_5678,
        }
    }

    fn should_drop(&mut self) -> bool {
        if self.percent == 0 {
            return false;
        }
        self.state = self
            .state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.state >> 16) % 100 < self.percent
    }
}

fn spawn_udp_reader(
    app: AppHandle,
    udp: UdpSession,
    tx: mpsc::Sender<Vec<u8>>,
    on_frame: Channel<InvokeResponseBody>,
    metrics: MetricsHandle,
    stream_id: String,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    let native = stream_id == DEFAULT_STREAM;
    tokio::spawn(async move {
        let mut receiver = if let Some(token) = udp.media_token {
            let keyed = match udp.session_nonce {
                Some(nonce) => Receiver::with_session_keys(udp.session_id, &token, &nonce),
                None => Receiver::with_token(udp.session_id, &token),
            };
            match keyed {
                Ok(receiver) => receiver,
                Err(error) => {
                    crate::app_log::append(&format!("authenticated UDP receiver failed: {error}"));
                    return;
                }
            }
        } else {
            Receiver::new(udp.session_id)
        };
        let mut loss = LossInjector::from_env();
        let mut reorderer = FrameReorderer::with_grace(UDP_REORDER_GRACE);
        let mut last_keyframe_request: Option<Instant> = None;
        let mut unwrapper = PtsUnwrapper::default();
        let mut buffer = vec![0u8; UDP_RECEIVE_BUFFER];
        let policy = NackPolicy::default();
        let mut tick = tokio::time::interval(NACK_TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut feedback_tick = tokio::time::interval(FEEDBACK_TICK);
        feedback_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut audio = UdpAudio::default();
        let mut audio_logged_at = Instant::now();
        let mut uplink = udp.uplink_target.map(UplinkNacks::new);

        loop {
            tokio::select! {
                biased;
                // Media-only reader: session liveness is owned by the TCP reader,
                // which has the ping/pong idle deadline. Cancellation still has to
                // be observed even when no datagram ever arrives.
                () = cancel.cancelled() => break,
                result = udp.socket.readable() => {
                    if result.is_err() {
                        break;
                    }
                    let recv_start = Instant::now();
                    let datagram = match udp.socket.try_recv_from(&mut buffer) {
                        Ok(datagram) => datagram,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                        Err(_) => break,
                    };
                    let recv_us = micros_u32(recv_start.elapsed());
                    let (length, _source) = datagram;
                    if loss.should_drop() {
                        continue;
                    }
                    let now = Instant::now();
                    let reassemble_start = Instant::now();
                    let result = receiver.ingest_datagram(&buffer[..length], now);
                    let ingest_us = micros_u32(reassemble_start.elapsed());
                    {
                        let mut state = metrics
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        state.record_viewer_stage(Stage::Reassemble, ingest_us);
                        state.record_viewer_stage(Stage::Recv, recv_us);
                    }
                    while let Some(datagram) = receiver.take_audio() {
                        audio.push(&datagram, now);
                    }
                    if !send_audio(&on_frame, audio.messages(now)) {
                        break;
                    }
                    match result {
                        Ok(Some(frame)) => {
                            metrics
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .record_receipt(frame.pts_us, client_monotonic_us());
                            let push_start = Instant::now();
                            let output = reorderer.push(frame, now);
                            let push_us = micros_u32(push_start.elapsed());
                            metrics
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .record_viewer_stage(Stage::Reassemble, push_us);
                            emit_frames(&on_frame, &mut unwrapper, output.frames, native);
                            if output.needs_keyframe {
                                request_keyframe(&tx);
                            }
                        }
                        Ok(_) => {}
                        Err(error) => {
                            // A corrupt or unrecoverable access unit must not
                            // reach WebCodecs. Its HEVC decoder treats that as
                            // fatal, unlike H.264, so resynchronize on an IDR.
                            let retry_now = last_keyframe_request
                                .is_none_or(|last| last.elapsed() >= Duration::from_millis(100));
                            if retry_now {
                                tracing::debug!(?error, "OPV2 access unit rejected; requesting IDR");
                                request_keyframe(&tx);
                                last_keyframe_request = Some(Instant::now());
                            }
                        }
                    }
                }
                _ = tick.tick() => {
                    let now = Instant::now();
                    if let Some(uplink) = uplink.as_mut() {
                        uplink.flush(&udp.socket, now).await;
                    }
                    for request in receiver.nack_candidates(now, policy) {
                        let Ok(payload) = encode_nack(&request) else {
                            continue;
                        };
                        let sent = match uplink.as_mut() {
                            Some(uplink) => uplink.send(&udp.socket, &mut receiver, &payload, now).await,
                            None => false,
                        };
                        if !sent
                            && let Err(error) = tx.try_send(packet(TYPE_NACK, 0, &payload))
                        {
                            tracing::debug!(%error, "TCP NACK dropped");
                        }
                    }
                    let output = reorderer.flush(now);
                    emit_frames(&on_frame, &mut unwrapper, output.frames, native);
                    if output.needs_keyframe {
                        request_keyframe(&tx);
                    }
                    if !send_audio(&on_frame, audio.messages(now)) {
                        break;
                    }
                    if let Some(request) = audio.jitter.nack(now) {
                        match encode_nack(&request) {
                            Ok(payload) => {
                                if let Err(error) = tx.try_send(packet(TYPE_NACK, 0, &payload)) {
                                    tracing::debug!(%error, "audio NACK dropped");
                                }
                            }
                            Err(error) => tracing::warn!(?error, "audio NACK encode failed"),
                        }
                    }
                }
                _ = feedback_tick.tick() => {
                    let report = receiver.report(Instant::now());
                    metrics
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .record_receiver_report(report.received_packets, report.lost_packets);
                    let payload = encode_feedback(&report);
                    if let Err(error) = tx.try_send(packet(TYPE_FEEDBACK, 0, &payload)) {
                        tracing::debug!(?error, "tx.try_send failed");
                    }
                    let stats = audio.jitter.stats();
                    if stats.received > 0 && audio_logged_at.elapsed() >= Duration::from_secs(10) {
                        audio_logged_at = Instant::now();
                        tracing::info!(
                            received = stats.received,
                            duplicates = stats.duplicates,
                            late = stats.late,
                            recovered = stats.recovered,
                            lost = stats.lost,
                            nacks = stats.nacks,
                            malformed = receiver.malformed_audio(),
                            "opus udp audio"
                        );
                    }
                }
            }
        }
        if let Err(error) = app.emit("orchard-stream-closed", stream_id.as_str()) {
            tracing::debug!(?error, "app.emit failed");
        }
    })
}

/// Forwards Opus frames to the webview. Returns false once the channel closed.
fn send_audio(on_frame: &Channel<InvokeResponseBody>, messages: Vec<Vec<u8>>) -> bool {
    for message in messages {
        if let Err(error) = on_frame.send(InvokeResponseBody::Raw(message)) {
            crate::app_log::append(&format!("udp reader audio channel closed: {error}"));
            return false;
        }
    }
    true
}

fn spawn_clock(tx: mpsc::Sender<Vec<u8>>, cancel: CancellationToken) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                _ = tick.tick() => {}
            }
            if let Err(error) = tx.try_send(ping_packet(client_monotonic_us())) {
                if matches!(error, mpsc::error::TrySendError::Closed(_)) {
                    break;
                }
                tracing::debug!(?error, "tx.try_send failed");
            }
        }
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn connect_orchard_stream(
    app: AppHandle,
    state: tauri::State<'_, StreamManager>,
    host: String,
    port: u16,
    width: Option<u16>,
    height: Option<u16>,
    fps: Option<u16>,
    bitrate_kbps: Option<u32>,
    codec: Option<u8>,
    codec_mask: Option<u8>,
    quality: Option<u8>,
    match_refresh: Option<bool>,
    transport: Option<String>,
    pairing_key: Option<String>,
    allow_legacy_pairing: Option<bool>,
    stream_id: Option<String>,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<StreamInfo, String> {
    let stream_id = stream_key(stream_id);
    let native = stream_id == DEFAULT_STREAM;
    let address = format!("{host}:{port}");
    let pairing_text = if let Some(code) = pairing_key
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
    {
        Some(code.to_string())
    } else {
        let saved_address = address.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::storage::load_pairing_code(&saved_address)
        })
        .await
        .map_err(|error| format!("saved pairing task: {error}"))?
        .map_err(|error| error.to_string())?
    };
    let pairing_key = pairing_text
        .as_deref()
        .map(PairingKey::parse)
        .transpose()
        .map_err(|error| format!("pairing code: {error}"))?;
    let client_id = tauri::async_runtime::spawn_blocking(crate::storage::load_or_create_client_id)
        .await
        .map_err(|error| format!("client id task: {error}"))?
        .map_err(|error| error.to_string())?;
    let pairing = pairing_key.as_ref().map(|key| PairingAttempt {
        key,
        pin: if key.is_pin() {
            pairing_text.as_deref()
        } else {
            None
        },
        allow_legacy: allow_legacy_pairing.unwrap_or(false),
    });
    crate::app_log::append(&format!(
        "connect request address={address} codec={codec:?} transport={transport:?} paired={} fps={fps:?} bitrate={bitrate_kbps:?}",
        pairing_key.is_some()
    ));
    let request = StreamRequest {
        width: width.unwrap_or(1920),
        height: height.unwrap_or(1080),
        fps: fps.unwrap_or(60),
        bitrate_kbps: bitrate_kbps.unwrap_or(20_000),
        codec: codec.unwrap_or(1),
        codec_mask,
        quality_percent: quality.unwrap_or(72).min(95),
        flags: if match_refresh.unwrap_or(false) {
            HELLO_FLAG_MATCH_REFRESH
        } else {
            0
        },
        // Paired UDP is authenticated with a key derived from the pairing token.
        udp: matches!(transport.as_deref(), Some("udp" | "auto")),
    };
    let OpenedSession {
        info,
        read_half,
        mut write_half,
        udp,
    } = open_with_fallback(&address, &request, pairing.as_ref(), &client_id)
        .await
        .map_err(|error| {
            crate::app_log::append(&format!("connect failed: {error}"));
            error
        })?;

    tracing::info!(
        %address,
        width = info.width,
        height = info.height,
        fps = info.fps,
        codec = %info.codec,
        transport = %info.transport,
        "OrchardStream host connected"
    );
    if native {
        crate::native_video::set_stream_codec(&info.codec);
        crate::native_video::reset_stream();
    }
    crate::app_log::append(&format!(
        "connected {}x{}@{} codec={} transport={}",
        info.width, info.height, info.fps, info.codec, info.transport
    ));

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let cancel = CancellationToken::new();
    let mut tasks: Vec<JoinHandle<()>> = Vec::new();
    tasks.push(tokio::spawn({
        let cancel = cancel.clone();
        async move {
            loop {
                let packet = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    packet = rx.recv() => match packet {
                        Some(packet) => packet,
                        None => break,
                    },
                };
                let write =
                    tokio::time::timeout(STREAM_WRITE_TIMEOUT, write_half.write_all(&packet));
                let result = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    result = write => result,
                };
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::debug!(%error, "stream writer stopped");
                        break;
                    }
                    Err(_elapsed) => {
                        tracing::warn!(
                            timeout_ms = STREAM_WRITE_TIMEOUT.as_millis(),
                            "stream write stalled; dropping connection"
                        );
                        break;
                    }
                }
            }
        }
    }));

    let metrics: MetricsHandle = Arc::new(StdMutex::new(StreamMetricsState::default()));
    let audio: AudioHandle = Arc::new(StdMutex::new(AudioNegotiation::default()));
    if let Some(udp) = udp {
        // Even when video bypasses TCP via OPV2, the TCP reader must stay
        // alive for audio, clipboard, notices, and capability updates.
        tasks.push(spawn_tcp_reader(
            app.clone(),
            read_half,
            Some(on_frame.clone()),
            Arc::clone(&metrics),
            Arc::clone(&audio),
            tx.clone(),
            false,
            stream_id.clone(),
            cancel.clone(),
        ));
        tasks.push(spawn_udp_reader(
            app,
            udp,
            tx.clone(),
            on_frame,
            Arc::clone(&metrics),
            stream_id.clone(),
            cancel.clone(),
        ));
    } else {
        tasks.push(spawn_tcp_reader(
            app,
            read_half,
            Some(on_frame),
            Arc::clone(&metrics),
            Arc::clone(&audio),
            tx.clone(),
            true,
            stream_id.clone(),
            cancel.clone(),
        ));
    }
    tasks.push(spawn_clock(tx.clone(), cancel.clone()));
    // The macOS host sends capabilities (and its audio codecs) only on
    // request; the Windows host also sends them unprompted.
    if let Err(error) = tx.try_send(control_packet(CONTROL_CAPABILITIES, 0)) {
        tracing::warn!(%error, "could not request host capabilities");
    }

    let replaced = state.inner.lock().await.insert(
        stream_id,
        Connection {
            tx,
            audio,
            metrics,
            cancel,
            tasks,
        },
    );
    if let Some(previous) = replaced {
        previous.shutdown().await;
    }

    Ok(info)
}

#[tauri::command]
pub(crate) async fn disconnect_orchard_stream(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id);
    let native = key == DEFAULT_STREAM;
    let connection = state.inner.lock().await.remove(&key);
    if let Some(connection) = connection {
        connection.shutdown().await;
    }
    if native {
        crate::native_video::reset_stream();
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_orchard_audio(
    state: tauri::State<'_, StreamManager>,
    enabled: bool,
    opus: Option<bool>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id.clone());
    let pending = {
        let guard = state.inner.lock().await;
        let Some(connection) = guard.get(&key) else {
            return Ok(());
        };
        let mut audio = connection
            .audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        audio.enabled = enabled;
        audio.client_opus = opus.unwrap_or(false);
        audio.pending()
    };
    if let Some(value) = pending {
        tracing::info!(value, "host audio control");
        enqueue(&state, stream_id, control_packet(CONTROL_AUDIO, value)).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn request_orchard_clipboard(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(CONTROL_CLIPBOARD_READ, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_clipboard(
    state: tauri::State<'_, StreamManager>,
    text: Option<String>,
    stream_id: Option<String>,
) -> Result<usize, String> {
    let text = match text {
        Some(text) => text,
        None => {
            // Reading the system clipboard can block while another process
            // holds it (Windows clipboard chain), so it must not run on an
            // async worker thread.
            tokio::task::spawn_blocking(local_clipboard_text)
                .await
                .map_err(|error| format!("clipboard task failed: {error}"))??
        }
    };
    if text.len() > CLIPBOARD_LIMIT {
        return Err(format!(
            "clipboard is {} bytes; the host accepts at most {CLIPBOARD_LIMIT}",
            text.len()
        ));
    }
    enqueue(
        &state,
        stream_id,
        packet(TYPE_CLIPBOARD, 0, text.as_bytes()),
    )
    .await;
    Ok(text.len())
}

#[tauri::command]
pub(crate) fn write_local_clipboard(text: String) -> Result<(), String> {
    arboard::Clipboard::new()
        .map_err(|error| format!("open clipboard: {error}"))?
        .set_text(text)
        .map_err(|error| format!("write clipboard: {error}"))
}

fn local_clipboard_text() -> Result<String, String> {
    arboard::Clipboard::new()
        .map_err(|error| format!("open clipboard: {error}"))?
        .get_text()
        .map_err(|error| format!("read clipboard: {error}"))
}

#[tauri::command]
pub(crate) async fn start_orchard_windows_host(
    state: tauri::State<'_, StreamManager>,
    port: Option<u16>,
    fps: Option<u32>,
    bitrate_kbps: Option<u32>,
    max_viewers: Option<u8>,
    require_consent: Option<bool>,
    view_only: Option<bool>,
) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (
            state,
            port,
            fps,
            bitrate_kbps,
            max_viewers,
            require_consent,
            view_only,
        );
        Err("In-process hardware stream host is currently available on Windows".to_string())
    }

    #[cfg(target_os = "windows")]
    {
        let mut guard = state
            .windows_host
            .lock()
            .map_err(|_| "stream host state poisoned".to_string())?;
        if let Some(previous) = guard.take() {
            if let Err(error) = previous.shutdown_tx.send(true) {
                tracing::debug!(%error, "previous windows host already stopped");
            }
            previous.task.abort();
        }

        let bound_port = port.unwrap_or(5901);
        let args = orchardpane_windows_host::HostArgs {
            bind: "0.0.0.0".to_string(),
            port: bound_port,
            fps: fps.unwrap_or(120),
            bitrate_kbps: bitrate_kbps.unwrap_or(80_000),
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            pairing_pin: None,
            allow_legacy_pairing: true,
            pin_tracker: None,
            pin_updates: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: max_viewers.unwrap_or(4) as usize,
            require_consent: require_consent.unwrap_or(false),
            view_only: view_only.unwrap_or(false),
            latency_sample: 60,
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            tracing::info!(bound_port, "OrchardStream in-process Windows host starting");
            if let Err(error) = orchardpane_windows_host::run_with_shutdown(args, shutdown_rx).await
            {
                tracing::error!(%error, "Windows host task ended with error");
            }
        });

        *guard = Some(ActiveStreamHost { shutdown_tx, task });
        tracing::info!(bound_port, "OrchardStream Windows host started in-process");
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn orchard_windows_host_running(
    state: tauri::State<'_, StreamManager>,
) -> Result<bool, String> {
    let guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    Ok(guard.as_ref().is_some_and(|h| !h.task.is_finished()))
}

#[tauri::command]
pub(crate) async fn stop_orchard_windows_host(
    state: tauri::State<'_, StreamManager>,
) -> Result<(), String> {
    let mut guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    if let Some(host) = guard.take() {
        if let Err(error) = host.shutdown_tx.send(true) {
            tracing::debug!(%error, "windows host already stopped");
        }
        host.task.abort();
        tracing::info!("Windows NVENC host stopped");
    }
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the API deliberately takes ownership"
)]
#[tauri::command]
pub(crate) fn save_debug_frame(width: u32, height: u32, rgba: Vec<u8>) -> Result<String, String> {
    if width == 0 || height == 0 || width > 2048 || height > 2048 {
        return Err("invalid debug frame size".to_string());
    }
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().map(|h| w * h * 4))
        .ok_or_else(|| "debug frame size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "debug frame has {} bytes, expected {expected}",
            rgba.len()
        ));
    }
    let row_stride =
        (usize::try_from(width).map_err(|_| "width overflow".to_string())? * 3 + 3) & !3;
    let image_size = row_stride
        .checked_mul(usize::try_from(height).map_err(|_| "height overflow".to_string())?)
        .ok_or_else(|| "debug frame image size overflow".to_string())?;
    let file_size = 54usize
        .checked_add(image_size)
        .ok_or_else(|| "debug frame file size overflow".to_string())?;
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&u32::try_from(file_size).unwrap_or(u32::MAX).to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&i32::try_from(width).unwrap_or(i32::MAX).to_le_bytes());
    bmp.extend_from_slice(&i32::try_from(height).unwrap_or(i32::MAX).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&u32::try_from(image_size).unwrap_or(u32::MAX).to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    let width_usize = usize::try_from(width).map_err(|_| "width overflow".to_string())?;
    let height_usize = usize::try_from(height).map_err(|_| "height overflow".to_string())?;
    for y in (0..height_usize).rev() {
        for x in 0..width_usize {
            let index = (y * width_usize + x) * 4;
            bmp.push(rgba[index + 2]);
            bmp.push(rgba[index + 1]);
            bmp.push(rgba[index]);
        }
        while bmp.len() % 4 != 0 {
            bmp.push(0);
        }
    }
    #[cfg(target_os = "macos")]
    let path = std::path::PathBuf::from("/tmp/orchard-mac-frame.bmp");
    #[cfg(not(target_os = "macos"))]
    let path = std::env::temp_dir().join("orchard-mac-frame.bmp");
    std::fs::write(&path, &bmp).map_err(|error| format!("write {}: {error}", path.display()))?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub(crate) async fn get_orchard_stream_metrics(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<StreamMetricsSnapshot, String> {
    let key = stream_key(stream_id);
    let guard = state.inner.lock().await;
    let Some(connection) = guard.get(&key) else {
        return Ok(StreamMetricsSnapshot::default());
    };
    let snapshot = connection
        .metrics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot();
    Ok(snapshot)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn send_orchard_pointer(
    state: tauri::State<'_, StreamManager>,
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(
        &state,
        stream_id,
        mouse_packet(x, y, buttons, action, scroll_x, scroll_y),
    )
    .await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_key(
    state: tauri::State<'_, StreamManager>,
    app_state: tauri::State<'_, crate::AppState>,
    dom_code: String,
    key_char: Option<String>,
    down: bool,
    stream_id: Option<String>,
) -> Result<(), String> {
    // Honour the same Ctrl/Cmd swap setting the RFB viewport uses, so the
    // toggle stays meaningful inside the OrchardStream overlay.
    let config = app_state.input_bridge.lock().await.config.clone();
    let bridge = MacInputBridge::new(config);
    let keysym =
        bridge.translate_windows_key(&dom_code, key_char.and_then(|value| value.chars().next()));
    if let Some(keysym) = keysym {
        enqueue(&state, stream_id, key_packet(down, keysym)).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_keysym(
    state: tauri::State<'_, StreamManager>,
    down: bool,
    keysym: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, key_packet(down, keysym)).await;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn send_orchard_gamepad(
    state: tauri::State<'_, StreamManager>,
    id: u8,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(
        &state,
        stream_id,
        gamepad_packet(
            id,
            buttons,
            left_trigger,
            right_trigger,
            left_stick_x,
            left_stick_y,
            right_stick_x,
            right_stick_y,
        ),
    )
    .await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn request_orchard_keyframe(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(1, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_orchard_bitrate(
    state: tauri::State<'_, StreamManager>,
    bitrate_kbps: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(2, bitrate_kbps)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use orchardpane_transport::AudioFrame;

    #[test]
    fn legacy_pairing_error_has_the_machine_readable_prefix() {
        let message = legacy_pairing_required_message("192.0.2.5:5901");
        assert!(message.starts_with(LEGACY_PAIRING_REQUIRED_PREFIX));
        assert_eq!(LEGACY_PAIRING_REQUIRED_PREFIX, "legacy_pairing_required:");
        assert!(message.contains("192.0.2.5:5901"));
    }

    #[test]
    fn opus_is_requested_only_when_both_sides_support_it() {
        assert_eq!(audio_control_value(false, true, true), AUDIO_OFF);
        assert_eq!(audio_control_value(true, true, true), AUDIO_OPUS);
        assert_eq!(
            audio_control_value(true, false, true),
            AUDIO_PCM,
            "no WebCodecs Opus"
        );
        assert_eq!(
            audio_control_value(true, true, false),
            AUDIO_PCM,
            "PCM-only host"
        );

        assert!(host_lists_opus(
            br#"{"version":1,"audioCodecs":["pcm","opus"]}"#
        ));
        assert!(!host_lists_opus(br#"{"version":1,"audioCodecs":["pcm"]}"#));
        assert!(
            !host_lists_opus(br#"{"version":1,"audio":true}"#),
            "older host"
        );
        assert!(!host_lists_opus(br#"{"audioCodecs":"opus"}"#));
        assert!(!host_lists_opus(b"not json"));
    }

    #[test]
    fn negotiation_sends_each_value_once_and_upgrades_after_capabilities() {
        let mut state = AudioNegotiation {
            enabled: true,
            client_opus: true,
            ..AudioNegotiation::default()
        };
        // Before capabilities arrive the host is assumed PCM-only.
        assert_eq!(state.pending(), Some(AUDIO_PCM));
        assert_eq!(state.pending(), None);
        state.host_opus = true;
        assert_eq!(state.pending(), Some(AUDIO_OPUS));
        state.enabled = false;
        assert_eq!(state.pending(), Some(AUDIO_OFF));
    }

    #[test]
    fn released_opus_frames_carry_pts_loss_and_format() {
        let released = ReleasedAudio {
            frame: AudioFrame {
                sequence: 7,
                pts_us: 0x0102_0304_0506_0708,
                data: vec![0xFC, 1, 2],
            },
            lost_before: 3,
        };
        let message = opus_frame_message(&released, 48_000, 2);
        assert_eq!(&message[..4], &[OPUS_FRAME_MESSAGE_KIND, 2, 0, 0]);
        assert_eq!(read_u64(&message, 4), Some(0x0102_0304_0506_0708));
        assert_eq!(read_u32(&message, 12), Some(3));
        assert_eq!(read_u32(&message, 16), Some(48_000));
        assert_eq!(&message[OPUS_FRAME_HEADER..], &[0xFC, 1, 2]);
    }

    #[test]
    fn udp_audio_releases_frames_in_sequence_order() {
        let now = Instant::now();
        let datagram = |sequence: u32| AudioDatagram {
            encoding: AUDIO_ENCODING_OPUS,
            channels: 2,
            sample_rate: 48_000,
            frame_duration_us: 20_000,
            frames: vec![AudioFrame {
                sequence,
                pts_us: u64::from(sequence) * 20_000,
                data: vec![0xFC, u8::try_from(sequence).expect("small")],
            }],
        };
        let mut audio = UdpAudio::default();
        audio.push(&datagram(0), now);
        assert_eq!(audio.messages(now).len(), 1);
        // Sequence 2 waits for 1.
        audio.push(&datagram(2), now);
        assert_eq!(audio.messages(now), Vec::<Vec<u8>>::new());
        audio.push(&datagram(1), now);
        let released = audio.messages(now);
        assert_eq!(released.len(), 2);
        assert_eq!(read_u64(&released[0], 4), Some(20_000));
        assert_eq!(read_u64(&released[1], 4), Some(40_000));
        // Other encodings never reach the webview.
        let mut pcm = datagram(3);
        pcm.encoding = 1;
        audio.push(&pcm, now);
        assert_eq!(audio.messages(now), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn hello_matches_the_wire_format() {
        let packet = hello_packet(1920, 1080, 60, 20_000, 2, 72, 1, None, 0, None);
        assert_eq!(packet.get(0..4), Some(&opv1::MAGIC[..]));
        assert_eq!(packet[4], TYPE_HELLO);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            15
        );
        assert_eq!(u16::from_be_bytes([packet[16], packet[17]]), 1);
        assert_eq!(packet[18], 2);
        assert_eq!(packet[19], 1);
        assert_eq!(u16::from_be_bytes([packet[20], packet[21]]), 1920);
        assert_eq!(u16::from_be_bytes([packet[22], packet[23]]), 1080);
        assert_eq!(u16::from_be_bytes([packet[24], packet[25]]), 60);
        assert_eq!(
            u32::from_be_bytes([packet[26], packet[27], packet[28], packet[29]]),
            20_000
        );
        assert_eq!(packet.len(), 31);
        assert_eq!(packet[30], 72);
    }

    #[test]
    fn hello_advertises_the_udp_endpoint() {
        let packet = hello_packet(
            1920,
            1080,
            60,
            20_000,
            2,
            72,
            1,
            Some(42000),
            0x1234_5678,
            None,
        );
        assert_eq!(packet.len(), 37);
        assert_eq!(packet[19], HELLO_FLAG_MATCH_REFRESH | HELLO_FLAG_UDP);
        assert_eq!(u16::from_be_bytes([packet[31], packet[32]]), 42000);
        assert_eq!(
            u32::from_be_bytes([packet[33], packet[34], packet[35], packet[36]]),
            0x1234_5678
        );
    }

    #[test]
    fn hello_appends_the_codec_mask_as_the_final_byte() {
        let plain = hello_packet(1920, 1080, 60, 20_000, 3, 72, 1, None, 0, Some(0b111));
        assert_eq!(plain.len(), 32);
        assert_eq!(plain[18], 3);
        assert_eq!(plain[31], 0b111);
        let udp = hello_packet(
            1920,
            1080,
            60,
            20_000,
            3,
            72,
            1,
            Some(42000),
            7,
            Some(0b101),
        );
        assert_eq!(udp.len(), 38);
        assert_eq!(udp[37], 0b101);
        // The host reads the mask from the same offsets the client writes.
        assert_eq!(codec::mask_from_hello(&plain[16..], false), Some(0b111));
        assert_eq!(codec::mask_from_hello(&udp[16..], true), Some(0b101));
    }

    #[test]
    fn mac_ack_reports_video_pixel_pointer_space() {
        let mut payload = vec![0, 1];
        payload.extend_from_slice(&1280u16.to_be_bytes());
        payload.extend_from_slice(&720u16.to_be_bytes());
        payload.extend_from_slice(&60u16.to_be_bytes());
        payload.extend_from_slice(&2u32.to_be_bytes());
        payload.extend_from_slice(&2560.0f32.to_be_bytes());
        payload.extend_from_slice(&1440.0f32.to_be_bytes());
        payload.push(0); // TCP
        payload.push(0); // macOS input space: video pixels
        let parsed = parse_ack(&payload).expect("ack should parse");
        assert!(!parsed.info.pointer_in_points);
    }

    #[test]
    fn ack_parses_the_host_reply() {
        let mut payload = Vec::new();
        payload.push(0); // ok
        payload.push(2); // hevc
        payload.extend_from_slice(&1920u16.to_be_bytes());
        payload.extend_from_slice(&1080u16.to_be_bytes());
        payload.extend_from_slice(&60u16.to_be_bytes());
        payload.extend_from_slice(&7u32.to_be_bytes());
        payload.extend_from_slice(&1920.0f32.to_be_bytes());
        payload.extend_from_slice(&1080.0f32.to_be_bytes());
        payload.push(1); // UDP accepted
        payload.push(1); // Windows input space: desktop points
        payload.extend_from_slice(&42000u16.to_be_bytes());

        let parsed = parse_ack(&payload).expect("ack should parse");
        assert!(parsed.udp);
        assert_eq!(parsed.udp_source_port, 42000);
        let info = parsed.info;
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
        assert_eq!(info.fps, 60);
        assert_eq!(info.display_id, 7);
        assert_eq!(info.point_width, 1920.0);
        assert_eq!(info.point_height, 1080.0);
        assert!(info.pointer_in_points, "Windows replies use desktop points");
        assert_eq!(info.codec, "hevc");
        assert_eq!(info.transport, "udp");
    }

    #[test]
    fn ack_source_port_is_optional_and_ignored_for_tcp() {
        let mut payload = vec![0u8; 24];
        payload[1] = 1;
        payload[2..4].copy_from_slice(&1280u16.to_be_bytes());
        payload[4..6].copy_from_slice(&720u16.to_be_bytes());
        payload[6..8].copy_from_slice(&60u16.to_be_bytes());
        payload[20] = 0;
        payload[22..24].copy_from_slice(&42000u16.to_be_bytes());
        let parsed = parse_ack(&payload).expect("legacy ACK");
        assert!(!parsed.udp);
        assert_eq!(parsed.udp_source_port, 0);

        payload.truncate(22);
        payload[20] = 1;
        let parsed = parse_ack(&payload).expect("ACK without source port");
        assert!(parsed.udp);
        assert_eq!(parsed.udp_source_port, 0);
    }

    fn udp_ack(source_port: u16) -> Vec<u8> {
        let mut payload = vec![0u8; 24];
        payload[1] = 1;
        payload[2..4].copy_from_slice(&1280u16.to_be_bytes());
        payload[4..6].copy_from_slice(&720u16.to_be_bytes());
        payload[6..8].copy_from_slice(&60u16.to_be_bytes());
        payload[20] = 1;
        payload[22..24].copy_from_slice(&source_port.to_be_bytes());
        payload
    }

    #[test]
    fn ack_parses_the_session_key_nonce() {
        let mut payload = vec![0u8; 20];
        payload[1] = 1;
        payload.extend_from_slice(&[1, 1, 0x9C, 0x40]); // udp, pointer points, port 40000
        payload.push(UPLINK_NACK | SESSION_KEYS);
        let nonce = [9u8; SESSION_NONCE_LEN];
        let mut full = payload.clone();
        full.extend_from_slice(&nonce);
        assert_eq!(
            parse_ack(&full).expect("session ack").session_nonce,
            Some(nonce)
        );
        // The flag without the nonce is malformed, not a silent downgrade.
        assert!(parse_ack(&payload).is_err());
        // A flag-free ACK from an older host has no nonce.
        let mut legacy = vec![0u8; 20];
        legacy[1] = 1;
        legacy.extend_from_slice(&[1, 1, 0x9C, 0x40, UPLINK_NACK]);
        assert_eq!(parse_ack(&legacy).expect("legacy ack").session_nonce, None);
    }

    #[test]
    fn ack_parses_the_uplink_nack_flag() {
        // Older hosts send 24 bytes: NACKs stay on TCP.
        let mut payload = udp_ack(42000);
        assert!(!parse_ack(&payload).expect("legacy ACK").uplink_nack);

        payload.push(UPLINK_NACK);
        assert_eq!(HELLO_ACK_UPLINK_OFFSET, 24);
        assert!(parse_ack(&payload).expect("uplink ACK").uplink_nack);

        // Unknown flag bits alone do not enable it.
        payload[HELLO_ACK_UPLINK_OFFSET] = 0xFC; // bit 1 is now SESSION_KEYS
        assert!(!parse_ack(&payload).expect("other flags").uplink_nack);

        // Without a sender port there is nowhere to send it.
        let mut no_port = udp_ack(0);
        no_port.push(UPLINK_NACK);
        assert!(!parse_ack(&no_port).expect("no port").uplink_nack);

        // TCP video never uses the uplink.
        payload[HELLO_ACK_UPLINK_OFFSET] = UPLINK_NACK;
        payload[20] = 0;
        assert!(!parse_ack(&payload).expect("TCP ACK").uplink_nack);
    }

    #[tokio::test]
    async fn uplink_sends_each_sealed_nack_twice_from_the_media_socket() {
        let token = [7u8; 32];
        let host = UdpSocket::bind(("127.0.0.1", 0)).await.expect("host");
        let media = UdpSocket::bind(("127.0.0.1", 0)).await.expect("media");
        let mut receiver = Receiver::with_token(21, &token).expect("receiver");
        let mut uplink = UplinkNacks::new(host.local_addr().expect("host address"));
        let request = orchardpane_transport::NackRequest::whole_frame(5, 0);
        let encoded = encode_nack(&request).expect("encode");

        let start = Instant::now();
        assert!(uplink.send(&media, &mut receiver, &encoded, start).await);
        uplink.flush(&media, start).await;
        assert_eq!(uplink.resends.len(), 1, "second copy waits");
        uplink.flush(&media, start + UPLINK_RESEND_DELAY).await;
        assert!(uplink.resends.is_empty());

        let mut opener =
            orchardpane_transport::UplinkOpener::from_token(21, &token).expect("opener");
        let media_port = media.local_addr().expect("media address").port();
        let mut buffer = [0u8; UDP_RECEIVE_BUFFER];
        let mut copies = Vec::new();
        for _ in 0..2 {
            let (length, source) =
                tokio::time::timeout(Duration::from_secs(1), host.recv_from(&mut buffer))
                    .await
                    .expect("uplink timeout")
                    .expect("uplink datagram");
            assert_eq!(source.port(), media_port);
            copies.push(buffer[..length].to_vec());
        }
        assert_eq!(copies[0], copies[1]);
        let nack = opener.open(&copies[0], start).expect("sealed NACK");
        assert_eq!(nack.frame_id, 5);
        assert!(opener.open(&copies[1], start).is_err(), "copy is a replay");

        // An unpaired receiver never seals: the caller falls back to TCP.
        let mut plain = Receiver::new(21);
        assert!(!uplink.send(&media, &mut plain, &encoded, start).await);
        assert!(uplink.resends.is_empty());
    }

    #[test]
    fn ack_reports_busy_and_short_payloads() {
        let mut busy = vec![1u8; 20];
        busy[0] = 1;
        assert!(parse_ack(&busy).is_err());
        assert!(parse_ack(&[0u8; 19]).is_err());
    }

    #[tokio::test]
    async fn udp_punch_uses_the_media_socket() {
        let receiver = UdpSocket::bind(("127.0.0.1", 0)).await.expect("receiver");
        let target = receiver.local_addr().expect("receiver address");
        let media = UdpSocket::bind(("127.0.0.1", 0)).await.expect("media");
        send_udp_punch(&media, target).await.expect("punch");
        let mut buffer = [1u8; 8];
        let (length, source) =
            tokio::time::timeout(Duration::from_secs(1), receiver.recv_from(&mut buffer))
                .await
                .expect("punch timeout")
                .expect("punch datagram");
        assert_eq!(length, 1);
        assert_eq!(buffer[0], 0);
        assert_eq!(
            source.port(),
            media.local_addr().expect("media address").port()
        );
    }

    #[test]
    fn metrics_expose_p95_latency_and_loss() {
        let mut state = StreamMetricsState {
            best_rtt_us: 1_000,
            ..StreamMetricsState::default()
        };
        for index in 1..=100u64 {
            state.compute(
                TimingSample {
                    pts_us: u32::try_from(index).expect("pts"),
                    capture_host_us: 0,
                    send_host_us: index * 1_000,
                    host_stages: None,
                },
                index * 1_000 + 2_000,
            );
            state.record_receiver_report(1_000, u32::try_from(index % 5).expect("loss"));
        }
        state.record_pong(0, 1_000, 1_000, 4_000);
        let snapshot = state.snapshot();
        assert_eq!(snapshot.transit_ms, 2.0);
        assert_eq!(snapshot.rtt_ms, 4.0);
        assert_eq!(snapshot.rtt_p95_ms, 4.0);
        assert!(snapshot.capture_age_p95_ms >= 95.0);
        assert!(snapshot.packet_loss_pct > 0.0);
        assert!(snapshot.packet_loss_p95_pct > 0.0);
    }

    #[test]
    fn metrics_serialize_the_camel_case_contract() {
        let json = serde_json::to_value(StreamMetricsSnapshot::default()).expect("serialize");
        for key in [
            "rttMs",
            "encodeMs",
            "transitMs",
            "captureAgeMs",
            "rttP95Ms",
            "encodeP95Ms",
            "transitP95Ms",
            "captureAgeP95Ms",
            "packetLossPct",
            "packetLossP95Pct",
            "stages",
            "windowMs",
        ] {
            assert!(json.get(key).is_some(), "missing {key} in {json}");
        }
    }

    #[test]
    fn timing_packet_lengths_parse_compatibly() {
        fn payload(length: usize) -> Vec<u8> {
            let mut payload = vec![0u8; 80];
            payload[0..4].copy_from_slice(&7u32.to_be_bytes());
            payload[4..12].copy_from_slice(&1_000u64.to_be_bytes());
            payload[12..20].copy_from_slice(&9_000u64.to_be_bytes());
            payload[20..24].copy_from_slice(&8_000u32.to_be_bytes());
            payload[24..28].copy_from_slice(&900u32.to_be_bytes());
            payload[28..32].copy_from_slice(&3_500u32.to_be_bytes());
            payload[32..36].copy_from_slice(&120u32.to_be_bytes());
            let windows = [
                [1_000u32, 1_100, 1_200],
                [4_000, 4_300, 4_400],
                [200, 220, 240],
            ];
            for (stage, values) in windows.iter().enumerate() {
                let base = 40 + stage * 12;
                for (index, value) in values.iter().enumerate() {
                    let start = base + index * 4;
                    payload[start..start + 4].copy_from_slice(&value.to_be_bytes());
                }
            }
            payload[76..80].copy_from_slice(&58u32.to_be_bytes());
            payload.truncate(length);
            payload
        }

        let metrics: MetricsHandle = Arc::new(StdMutex::new(StreamMetricsState::default()));
        assert!(!handle_metrics_packet(&metrics, TYPE_TIMING, &payload(23)));
        assert!(
            metrics.lock().expect("metrics").pending.is_empty(),
            "a short payload must be ignored, not half-parsed"
        );

        assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(24)));
        {
            let state = metrics.lock().expect("metrics");
            let sample = state.pending.get(&7).expect("legacy sample");
            assert_eq!(sample.host_stages, None);
            assert_eq!(state.host_window.stage(Stage::Capture).samples, 0);
        }

        assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(40)));
        {
            let state = metrics.lock().expect("metrics");
            let sample = state.pending.get(&7).expect("stage sample");
            assert_eq!(sample.host_stages, Some([900, 3_500, 120]));
            assert_eq!(
                state.host_window.stage(Stage::Capture).samples,
                0,
                "a 40-byte payload carries no window"
            );
        }

        assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(80)));
        let state = metrics.lock().expect("metrics");
        let capture = state.host_window.stage(Stage::Capture);
        assert_eq!(
            (capture.p50_us, capture.p95_us, capture.p99_us),
            (1_000, 1_100, 1_200)
        );
        assert_eq!(capture.samples, 58);
        let encode = state.host_window.stage(Stage::Encode);
        assert_eq!((encode.p50_us, encode.p95_us), (4_000, 4_300));
        assert_eq!(state.host_window.stage(Stage::Send).p99_us, 240);
    }

    #[test]
    fn mouse_packet_is_twelve_bytes() {
        let packet = mouse_packet(640, 480, 1, 1, 0, 0);
        assert_eq!(packet[4], TYPE_MOUSE);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            12
        );
        assert_eq!(u16::from_be_bytes([packet[16], packet[17]]), 640);
        assert_eq!(u16::from_be_bytes([packet[18], packet[19]]), 480);
        assert_eq!(packet[20], 1);
        assert_eq!(packet[21], 1);
    }

    #[test]
    fn key_packet_is_six_bytes() {
        let packet = key_packet(true, 0xFFE1);
        assert_eq!(packet[4], TYPE_KEY);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            6
        );
        assert_eq!(packet[16], 1);
        assert_eq!(
            u32::from_be_bytes([packet[18], packet[19], packet[20], packet[21]]),
            0xFFE1
        );
    }

    #[tokio::test]
    async fn peer_read_times_out_instead_of_blocking_forever() {
        // A half-open connection delivers no bytes at all; the read must end.
        let (mut reader, _writer) = tokio::io::duplex(64);
        let cancel = CancellationToken::new();
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            read_packet_bounded(&mut reader, &cancel, Duration::from_millis(50)),
        )
        .await
        .expect("a silent peer must hit the idle deadline");
        assert!(matches!(result, Ok(PeerRead::Idle)), "{result:?}");
    }

    #[tokio::test]
    async fn peer_read_is_interrupted_by_cancellation() {
        let (mut reader, _writer) = tokio::io::duplex(64);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            token.cancel();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            read_packet_bounded(&mut reader, &cancel, Duration::from_secs(30)),
        )
        .await
        .expect("cancellation must interrupt an idle read");
        assert!(matches!(result, Ok(PeerRead::Cancelled)), "{result:?}");
    }

    #[tokio::test]
    async fn peer_read_returns_a_complete_packet() {
        let (mut reader, mut writer) = tokio::io::duplex(256);
        writer
            .write_all(&packet(TYPE_PONG, 0, &[1, 2, 3]))
            .await
            .expect("write packet");
        let result = read_packet_bounded(
            &mut reader,
            &CancellationToken::new(),
            Duration::from_secs(1),
        )
        .await
        .expect("read packet");
        assert!(
            matches!(&result, PeerRead::Packet(TYPE_PONG, payload, _) if payload == &[1, 2, 3]),
            "expected a complete PONG packet, got {result:?}"
        );
    }

    #[tokio::test]
    async fn connection_shutdown_cancels_joins_and_aborts() {
        let (tx, _rx) = mpsc::channel::<Vec<u8>>(1);
        let cancel = CancellationToken::new();
        let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&observed);
        let token = cancel.clone();
        let reader = tokio::spawn(async move {
            token.cancelled().await;
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        // A task that ignores cancellation must be aborted, not awaited forever.
        let stubborn = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
        });
        let connection = Connection {
            tx,
            audio: Arc::new(StdMutex::new(AudioNegotiation::default())),
            metrics: Arc::new(StdMutex::new(StreamMetricsState::default())),
            cancel,
            tasks: vec![reader, stubborn],
        };
        tokio::time::timeout(Duration::from_secs(2), connection.shutdown())
            .await
            .expect("shutdown must bound how long a stubborn task delays teardown");
        assert!(
            observed.load(std::sync::atomic::Ordering::SeqCst),
            "stream tasks must observe cancellation"
        );
    }
}
