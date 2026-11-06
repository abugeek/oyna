//! Client for the OynaStream Video v1 protocol spoken by the macOS host
//! (`macos-host/`). Frames are H.264 or HEVC Annex-B access units and are
//! forwarded to the webview as a packed binary message that `StreamView.tsx`
//! feeds straight into WebCodecs.
//!
//! Wire format: see `macos-host/PROTOCOL.md`.

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use oyna_device::{DeviceError, DeviceRuntime, connect_legacy, connect_once, connect_session};
use oyna_mac_input_bridge::{MacInputBridge, MacSystemGesture};
use oyna_pairing::{PairingKey, open_paired};
use oyna_transport::codec::{self, Codec};
use oyna_transport::{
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

use crate::device::DeviceState;

const MAGIC: &[u8; 4] = b"OYN1";
const HEADER_SIZE: usize = 16;

const TYPE_HELLO: u8 = 1;
const TYPE_ACK: u8 = 2;
const TYPE_VIDEO: u8 = 3;
const TYPE_MOUSE: u8 = 4;
const TYPE_KEY: u8 = 5;
const TYPE_CONTROL: u8 = 6;
const TYPE_PING: u8 = 7;
const TYPE_PONG: u8 = 8;
const TYPE_NACK: u8 = 9;
const TYPE_FEEDBACK: u8 = 10;
const TYPE_TIMING: u8 = 11;
const TYPE_CAPABILITIES: u8 = 12;
const TYPE_AUDIO: u8 = 13;
const TYPE_CLIPBOARD: u8 = 14;
const TYPE_NOTICE: u8 = 15;
const TYPE_GAMEPAD: u8 = 16;
/// One signed trust record (introduction or revocation) from the host.
const TYPE_TRUST: u8 = 17;
/// A headless host asks this device to approve a one-off request.
const TYPE_APPROVAL_REQUEST: u8 = 18;
/// This device's signed answer to that request.
const TYPE_APPROVAL: u8 = 19;

const CONTROL_CAPABILITIES: u8 = 20;
const CONTROL_AUDIO: u8 = 21;
const CONTROL_CLIPBOARD_READ: u8 = 23;
const CONTROL_PAUSE: u8 = 24;
const CONTROL_ACTIVATE: u8 = 27;
const CLIPBOARD_LIMIT: usize = 65_536;
const CAPABILITIES_LIMIT: usize = 32_768;
const NOTICE_LIMIT: usize = 2_048;

const HELLO_FLAG_MATCH_REFRESH: u8 = 0x01;
const HELLO_FLAG_UDP: u8 = 0x02;
const HELLO_FLAG_TAKEOVER: u8 = oyna_protocol::HELLO_FLAG_TAKEOVER;
const HELLO_FLAG_PRECONNECT: u8 = 0x40;

const UDP_RECEIVE_BUFFER: usize = 2_048;
const UDP_LOSS_ENV: &str = "OYNASTREAM_UDP_LOSS_PERCENT";
const NACK_TICK: Duration = Duration::from_millis(2);
const FEEDBACK_TICK: Duration = Duration::from_millis(100);
const UDP_REORDER_GRACE: Duration = Duration::from_millis(12);
/// Delay before the second copy of a sealed UDP NACK. Uplink loss is bursty,
/// so each NACK goes out twice 5-10 ms apart; the host drops whichever copy
/// arrives second as a replay.
const UPLINK_RESEND_DELAY: Duration = Duration::from_millis(6);

/// The one message a viewer shows when the only transport a host offers is the
/// removed plaintext one. Kept byte-for-byte identical across the viewers so a
/// person sees the same instruction everywhere (plan 13 SEC1).
pub(crate) const HOST_TOO_OLD_MESSAGE: &str =
    "This host is running an old, insecure version. Update it.";

/// Messages handed to the webview share a one-byte kind tag.
///
/// Video: `[1][flags][reserved u16][pts_us u64][annex-b bytes]`.
/// Audio: `[2][0][0][0]` followed by the OYN1 type-13 payload.
/// Clipboard: `[3][0][0][0]` followed by UTF-8.
/// Notice: `[4][0][0][0]` followed by UTF-8.
/// Capabilities: `[5][0][0][0]` followed by host-feature JSON.
/// OYN2 Opus frame: `[6][channels][0][0][pts_us u64][lost_before u32]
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

/// OYN2 audio datagrams in, sequence-ordered Opus frames out.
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tls_resumed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_resumed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connect_duration_ms: Option<u32>,
}

/// Media path efficiency counters and pipeline latencies (04-M7 / D11).
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MediaPathStats {
    pub cpu_pixel_bytes: u64,
    pub gpu_copies: u64,
    pub blocking_waits: u64,
    pub bitstream_bytes: u64,
    pub allocations: u64,
    pub frames_waiting_for_present: u32,
    pub dropped_frames: u64,
    pub audio_underruns: u64,
    pub decode_ms: f64,
    pub present_latency_ms: f64,
    pub present_jitter_ms: f64,
    pub presentation_gaps: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_field_names)]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_path: Option<MediaPathStats>,
}

#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_field_names)]
struct TimingSample {
    pts_us: u32,
    capture_host_us: u64,
    send_host_us: u64,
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
        self.encode_us = u32::try_from(sample.send_host_us.saturating_sub(sample.capture_host_us))
            .unwrap_or(u32::MAX);
        push_metric(&mut self.transit_samples, self.transit_us);
        push_metric(&mut self.capture_age_samples, self.capture_age_us);
        push_metric(&mut self.encode_samples, self.encode_us);
    }

    #[allow(clippy::cast_precision_loss)]
    fn snapshot(&self) -> StreamMetricsSnapshot {
        let total_packets = self.received_packets.saturating_add(self.lost_packets);
        let packet_loss_pct = if total_packets == 0 {
            0.0
        } else {
            self.lost_packets as f64 * 100.0 / total_packets as f64
        };
        let packet_loss_p95_pct = f64::from(p95_of(&self.loss_samples_centipercent)) / 100.0;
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
            media_path: None,
        }
    }
}

type MetricsHandle = Arc<StdMutex<StreamMetricsState>>;

/// Runtime-selected transport: pinned or device TLS. Plaintext OYN1 is never
/// one of the options (plan 13 SEC1).
trait ClientStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ClientStream for T {}

type BoxedStream = Box<dyn ClientStream>;
type BoxedReadHalf = ReadHalf<BoxedStream>;
type BoxedWriteHalf = WriteHalf<BoxedStream>;

struct Connection {
    tx: mpsc::Sender<Vec<u8>>,
    audio: AudioHandle,
    reader: JoinHandle<()>,
    udp_reader: Option<JoinHandle<()>>,
    clock_reader: JoinHandle<()>,
    metrics: MetricsHandle,
    paused: Arc<AtomicBool>,
}

/// Stream id used by the full-screen OynaStream overlay. Only this stream may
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

struct PreconnectedSession {
    address: String,
    opened: OpenedSession,
    created_at: Instant,
}

#[derive(Default)]
pub(crate) struct StreamManager {
    inner: Mutex<HashMap<String, Connection>>,
    windows_host: std::sync::Mutex<Option<ActiveStreamHost>>,
    preconnected: Arc<Mutex<Option<PreconnectedSession>>>,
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
            let _ = host.shutdown_tx.send(true);
            host.task.abort();
        }
    }
}

type CachedTokenEntry = ([u8; 32], Instant);
type ResumeTokenMap = HashMap<String, CachedTokenEntry>;

static RESUME_TOKEN_CACHE: OnceLock<StdMutex<ResumeTokenMap>> = OnceLock::new();

fn resume_token_cache() -> &'static StdMutex<ResumeTokenMap> {
    RESUME_TOKEN_CACHE.get_or_init(|| StdMutex::new(HashMap::new()))
}

fn take_cached_resume_token(address: &str) -> Option<[u8; 32]> {
    let mut cache = resume_token_cache().lock().ok()?;
    if let Some((token, created_at)) = cache.remove(address)
        && created_at.elapsed() < Duration::from_secs(60)
    {
        return Some(token);
    }
    None
}

fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // seq, unused by the host
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

#[allow(clippy::too_many_arguments)]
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
    // Optional trailing codec mask (see `oyna_transport::codec`). Older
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
            metrics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_timing(TimingSample {
                    pts_us,
                    capture_host_us,
                    send_host_us,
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
        if status == oyna_protocol::ACK_STATUS_IN_USE {
            let holder = oyna_protocol::HelloAck::decode(payload)
                .ok()
                .and_then(|a| a.holder_name)
                .unwrap_or_else(|| "another device".to_string());
            return Err(format!("the host is in use by {holder}"));
        }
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
            tls_resumed: None,
            token_resumed: None,
            connect_duration_ms: None,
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

async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(u8, Vec<u8>), String> {
    let mut header = [0u8; HEADER_SIZE];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|e| format!("read header: {e}"))?;
    if &header[0..4] != MAGIC {
        return Err("host sent an invalid magic value".to_string());
    }
    let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    if length > 16 * 1024 * 1024 {
        return Err(format!("host packet too large ({length} bytes)"));
    }
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("read payload: {e}"))?;
    Ok((header[4], payload))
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

#[allow(clippy::too_many_arguments)]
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
                tracing::warn!(%error, target = %self.target, "OYN2 UDP NACK send failed; using TCP");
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
    /// The host's identity key for a device session.
    host_key: Option<[u8; 32]>,
    /// True for a one-off request to an untrusted host.
    one_off: bool,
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
    resume_token: Option<[u8; 32]>,
}

enum OpenFailure {
    /// The host answered `.unsupported`, so another codec may work.
    Unsupported,
    /// The host only offers the removed plaintext protocol. Typed so the
    /// command boundary keeps the refusal distinct from an I/O message.
    HostTooOld,
    Message(String),
}

impl std::fmt::Display for OpenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl OpenFailure {
    fn message(&self) -> String {
        match self {
            Self::Unsupported => "the host rejected the stream request".to_string(),
            Self::HostTooOld => HOST_TOO_OLD_MESSAGE.to_string(),
            Self::Message(message) => message.clone(),
        }
    }
}

fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

/// A connected transport plus the media keys it established.
struct ConnectedTransport {
    stream: BoxedStream,
    /// Peer IP before TLS/split; the destination for the UDP punch.
    peer_ip: Option<std::net::IpAddr>,
    /// Takes the pairing token's place in the media key derivation.
    media_token: Option<[u8; 32]>,
    /// The exporter nonce for a device session; `None` lets the host pick one.
    media_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// The host's identity key when the connection is a device session.
    host_key: Option<[u8; 32]>,
    /// True for a one-off request to an untrusted host.
    one_off: bool,
    /// True when the TLS session resumed via a session ticket.
    tls_resumed: Option<bool>,
}

async fn connect_tcp(address: &str) -> Result<TcpStream, OpenFailure> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| OpenFailure::Message(format!("connect to {address}: timed out")))?
        .map_err(|e| OpenFailure::Message(format!("connect to {address}: {e}")))?;
    stream
        .set_nodelay(true)
        .map_err(|e| OpenFailure::Message(format!("set TCP_NODELAY: {e}")))?;
    Ok(stream)
}

async fn connect_device(
    address: &str,
    runtime: &DeviceRuntime,
) -> Result<ConnectedTransport, OpenFailure> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    let (tls, secrets) = connect_session(stream, runtime).await.map_err(|error| {
        if failure_means_host_is_too_old(&error) {
            OpenFailure::HostTooOld
        } else {
            OpenFailure::Message(format!("device session with {address}: {error}"))
        }
    })?;
    Ok(ConnectedTransport {
        stream: Box::new(tls),
        peer_ip,
        media_token: Some(secrets.media_secret),
        media_nonce: Some(secrets.media_nonce),
        host_key: Some(secrets.host_key),
        one_off: false,
        tls_resumed: Some(secrets.resumed),
    })
}

/// True when a device-TLS failure is the shape a plaintext-only host produces:
/// a protocol/TLS error, an immediate close, or no TLS answer at all. A host
/// that knows this device but refuses it sends a TLS alert, which must stay an
/// authentication error so the person is told to pair or check the device.
fn failure_means_host_is_too_old(error: &DeviceError) -> bool {
    match error {
        DeviceError::Io(error) => matches!(
            error.kind(),
            std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::InvalidData
        ),
        DeviceError::Tls(error) => tls_error_means_too_old(&error.to_string()),
        DeviceError::Protocol(_) | DeviceError::Timeout => true,
        _ => false,
    }
}

/// A TLS error that is not a trust decision or a server alert is what a
/// plaintext-only host produces when it tries to parse a ClientHello.
fn tls_error_means_too_old(text: &str) -> bool {
    let text = text.to_lowercase();
    !(text.contains("alert") || text.contains("certificate") || text.contains("unknown ca"))
}

/// Opens the long-code channel. With a device runtime, the `OPA2` exchange
/// upgrades both sides to identities on the same connection; without one, the
/// old pinned `OPA1` handshake is used.
async fn connect_pinned(
    address: &str,
    key: &PairingKey,
    device: Option<&Arc<DeviceRuntime>>,
) -> Result<ConnectedTransport, OpenFailure> {
    if let Some(runtime) = device {
        let (tls, upgraded) = connect_legacy(|| TcpStream::connect(address), key, runtime)
            .await
            .map_err(|error| {
                OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
            })?;
        match upgraded {
            Some(peer) => {
                tracing::info!(%address, device = %peer.name, "long pairing code upgraded to a device identity");
            }
            None => {
                tracing::info!(%address, "paired with the long code; the host cannot upgrade yet");
            }
        }
        let peer_ip = tls.get_ref().0.peer_addr().ok().map(|peer| peer.ip());
        Ok(ConnectedTransport {
            stream: Box::new(tls),
            peer_ip,
            media_token: Some(*key.token()),
            media_nonce: None,
            host_key: None,
            one_off: false,
            tls_resumed: Some(false),
        })
    } else {
        let stream = connect_tcp(address).await?;
        let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
        let tls = tokio::time::timeout(Duration::from_secs(15), open_paired(stream, key))
            .await
            .map_err(|_| OpenFailure::Message(format!("TLS pairing with {address}: timed out")))?
            .map_err(|error| {
                OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
            })?;
        Ok(ConnectedTransport {
            stream: Box::new(tls),
            peer_ip,
            media_token: Some(*key.token()),
            media_nonce: None,
            host_key: None,
            one_off: false,
            tls_resumed: Some(false),
        })
    }
}

/// Opens the best authentication the host and this device can agree on:
/// an identity-bound TLS session or a pinned long-code TLS session. There is
/// no plaintext fallback: a host that offers neither is refused with
/// [`HOST_TOO_OLD_MESSAGE`] before any hello is sent (plan 13 SEC1).
async fn open_session(
    address: &str,
    request: &StreamRequest,
    pairing_key: Option<&PairingKey>,
    device: Option<&Arc<DeviceRuntime>>,
    one_off: bool,
) -> Result<OpenedSession, OpenFailure> {
    let connect_start = Instant::now();
    let connected = if one_off {
        let runtime = device.ok_or_else(|| {
            OpenFailure::Message("one-off access needs a device identity".to_string())
        })?;
        let stream = connect_tcp(address).await?;
        let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
        let (tls, secrets) = connect_once(stream, runtime).await.map_err(|error| {
            OpenFailure::Message(format!("one-off access to {address}: {error}"))
        })?;
        ConnectedTransport {
            stream: Box::new(tls),
            peer_ip,
            media_token: Some(secrets.media_secret),
            media_nonce: Some(secrets.media_nonce),
            host_key: None,
            one_off: true,
            tls_resumed: Some(false),
        }
    } else if let Some(key) = pairing_key {
        connect_pinned(address, key, device).await?
    } else if let Some(runtime) = device {
        connect_device(address, runtime).await?
    } else {
        // Neither a device identity nor a long code: the old code would have
        // opened plaintext here. Refuse instead, before the TCP connection.
        tracing::warn!(%address, "refusing a host without device or long-code TLS");
        return Err(OpenFailure::HostTooOld);
    };
    run_handshake(address, request, connected, connect_start).await
}

async fn run_handshake(
    address: &str,
    request: &StreamRequest,
    connected: ConnectedTransport,
    connect_start: Instant,
) -> Result<OpenedSession, OpenFailure> {
    let ConnectedTransport {
        stream,
        peer_ip: udp_peer_ip,
        media_token,
        media_nonce,
        host_key,
        one_off,
        tls_resumed,
    } = connected;
    // Defence in depth: every transport this client can build is authenticated.
    // An unauthenticated one would make the UDP path and the hello plaintext.
    if media_token.is_none() {
        return Err(OpenFailure::HostTooOld);
    }
    let authenticated = media_token.is_some();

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
    if let Some(token) = request.resume_token {
        let flags = request.flags
            | if authenticated && udp_port.is_some() {
                HELLO_SESSION_KEYS
            } else {
                0
            };
        let packet =
            oyna_protocol::resume_packet(&token, flags, udp_port, udp_port.map(|_| udp_session_id));
        write_half
            .write_all(&packet)
            .await
            .map_err(|e| OpenFailure::Message(format!("send resume: {e}")))?;
    } else {
        write_half
            .write_all(&hello_packet(
                request.width,
                request.height,
                request.fps,
                request.bitrate_kbps,
                request.codec,
                request.quality_percent,
                // An authenticated UDP session asks for per-session media keys.
                request.flags
                    | if authenticated && udp_port.is_some() {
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
    }

    // A one-off request may wait for the owner to approve it on another
    // device; give that the approval lifetime instead of the normal handshake
    // budget. Other hosts may still be starting ScreenCaptureKit or waiting
    // for the Screen Recording prompt.
    let handshake_timeout = if one_off {
        Duration::from_secs(150)
    } else {
        Duration::from_secs(30)
    };
    let (kind, payload) = tokio::time::timeout(handshake_timeout, read_packet(&mut read_half))
        .await
        .map_err(|_| OpenFailure::Message(format!("{address} did not answer the handshake")))?
        .map_err(OpenFailure::Message)?;
    if kind != TYPE_ACK {
        return Err(OpenFailure::Message(format!(
            "expected hello ack, got packet type {kind}"
        )));
    }
    if payload.first() == Some(&2) {
        return Err(OpenFailure::Unsupported);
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
        // A device session uses the exporter nonce both ends already hold; a
        // long-code session uses the nonce the host chose and sent in the ack.
        let session_nonce = match (media_nonce, parsed.session_nonce) {
            (Some(nonce), _) => Some(nonce),
            (None, host_nonce) => host_nonce,
        };
        // Uplink datagrams are always sealed, so only authenticated sessions use it.
        let uplink_target = match (media_token.is_some() && parsed.uplink_nack, udp_peer_ip) {
            (true, Some(peer_ip)) => Some(SocketAddr::new(peer_ip, parsed.udp_source_port)),
            _ => None,
        };
        if let Some(target) = uplink_target {
            tracing::info!(%target, "OYN2 NACKs use the authenticated UDP uplink");
        }
        udp_socket.map(|socket| UdpSession {
            socket,
            session_id: udp_session_id,
            media_token,
            session_nonce,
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
    } else if authenticated {
        info.transport = "tls".to_string();
    } else {
        info.transport = "tcp".to_string();
    }
    info.tls_resumed = tls_resumed;
    info.token_resumed = Some(request.resume_token.is_some());
    info.connect_duration_ms =
        Some(u32::try_from(connect_start.elapsed().as_millis()).unwrap_or(u32::MAX));
    Ok(OpenedSession {
        info,
        read_half,
        write_half,
        udp,
        host_key,
        one_off,
    })
}

/// Opens a session, stepping down AV1 -> HEVC -> H.264 when the host rejects
/// the requested codec (an older host does not know AV1, a Mac may have no
/// HEVC encoder, or the operator pinned the host to H.264).
async fn open_with_fallback(
    address: &str,
    request: &StreamRequest,
    pairing_key: Option<&PairingKey>,
    device: Option<&Arc<DeviceRuntime>>,
    one_off: bool,
) -> Result<OpenedSession, OpenFailure> {
    let mut attempt = *request;
    loop {
        match open_session(address, &attempt, pairing_key, device, one_off).await {
            Ok(session) => return Ok(session),
            Err(failure) if attempt.resume_token.is_some() => {
                tracing::warn!(%address, %failure, "fast resume failed; retrying with full handshake");
                attempt.resume_token = None;
            }
            Err(OpenFailure::Unsupported) => {
                let offered = attempt
                    .codec_mask
                    .unwrap_or_else(|| Codec::from_wire(attempt.codec).map_or(0, Codec::mask_bit));
                let Some((codec, mask)) = codec::fallback_after_reject(offered, attempt.codec)
                else {
                    return Err(OpenFailure::Message(
                        "the host rejected the stream request".to_string(),
                    ));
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
            Err(failure) => return Err(failure),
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
        // set_oyna_audio call sends the initial value.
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

#[allow(clippy::too_many_arguments)]
fn spawn_tcp_reader(
    app: AppHandle,
    mut read_half: BoxedReadHalf,
    on_frame: Option<Channel<InvokeResponseBody>>,
    metrics: MetricsHandle,
    audio: AudioHandle,
    tx: mpsc::Sender<Vec<u8>>,
    video_over_tcp: bool,
    stream_id: String,
    device_runtime: Option<Arc<DeviceRuntime>>,
    address: String,
) -> JoinHandle<()> {
    let native = stream_id == DEFAULT_STREAM;
    tokio::spawn(async move {
        let mut first_packet = true;
        let mut logged_audio = false;
        loop {
            let (kind, payload) = match read_packet(&mut read_half).await {
                Ok(packet) => packet,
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
            if kind == oyna_protocol::header::PacketType::ResumeToken.wire_id() {
                if let Ok(token) = oyna_protocol::decode_resume_token(&payload) {
                    tracing::info!(%address, "cached fast resume token from host (Phase 2 D8 / SC2)");
                    if let Ok(mut cache) = resume_token_cache().lock() {
                        cache.insert(address.clone(), (token, Instant::now()));
                    }
                }
                continue;
            }
            if kind == TYPE_TRUST {
                if let Some(runtime) = device_runtime.as_ref() {
                    match runtime.apply_record(&payload) {
                        Ok(Some(event)) => {
                            tracing::info!(?event, "applied a signed trust record");
                        }
                        Ok(None) => tracing::debug!("trust record applied without a change"),
                        Err(error) => tracing::warn!(%error, "refused a trust record"),
                    }
                }
                continue;
            }
            if kind == TYPE_APPROVAL_REQUEST {
                if let Some(runtime) = device_runtime.as_ref() {
                    let pending =
                        runtime.approve_request(&payload, oyna_core::Permissions::ALL_PERSONAL);
                    match pending {
                        Ok(approval) => {
                            tracing::info!("approved a one-off access request");
                            if tx.send(packet(TYPE_APPROVAL, 0, &approval)).await.is_err() {
                                tracing::warn!("could not send the approval");
                                break;
                            }
                        }
                        Err(error) => tracing::warn!(%error, "could not approve the request"),
                    }
                }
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
        if let Err(error) = app.emit("oyna-stream-closed", stream_id.as_str()) {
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
                result = udp.socket.recv_from(&mut buffer) => {
                    let Ok((length, _source)) = result else {
                        break;
                    };
                    if loss.should_drop() {
                        continue;
                    }
                    let now = Instant::now();
                    let result = receiver.ingest_datagram(&buffer[..length], now);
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
                            let output = reorderer.push(frame, now);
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
                                tracing::debug!(?error, "OYN2 access unit rejected; requesting IDR");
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
                            && let Err(error) = tx.try_send(packet(TYPE_NACK, 0, &payload)) {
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
        if let Err(error) = app.emit("oyna-stream-closed", stream_id.as_str()) {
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

fn spawn_clock(tx: mpsc::Sender<Vec<u8>>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if let Err(error) = tx.try_send(ping_packet(client_monotonic_us())) {
                tracing::debug!(?error, "tx.try_send failed");
            }
        }
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn connect_oyna_stream(
    app: AppHandle,
    state: tauri::State<'_, StreamManager>,
    devices: tauri::State<'_, DeviceState>,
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
    one_off: Option<bool>,
    takeover: Option<bool>,
    stream_id: Option<String>,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<StreamInfo, String> {
    let stream_id = stream_key(stream_id);
    let native = stream_id == DEFAULT_STREAM;
    let address = format!("{host}:{port}");
    let pairing_key = pairing_key
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(PairingKey::parse)
        .transpose()
        .map_err(|error| format!("pairing code: {error}"))?;
    let one_off = one_off.unwrap_or(false);
    let is_takeover = takeover.unwrap_or(false);
    crate::app_log::append(&format!(
        "connect request address={address} codec={codec:?} transport={transport:?} paired={} one_off={one_off} takeover={is_takeover} fps={fps:?} bitrate={bitrate_kbps:?}",
        pairing_key.is_some()
    ));
    let device_runtime = match devices.runtime(&app) {
        Ok(runtime) => Some(runtime),
        Err(error) => {
            tracing::debug!(%error, "device identity unavailable; using the pairing-code path");
            None
        }
    };
    let resume_token = if is_takeover {
        None
    } else {
        take_cached_resume_token(&address)
    };
    let request = StreamRequest {
        width: width.unwrap_or(1920),
        height: height.unwrap_or(1080),
        fps: fps.unwrap_or(60),
        bitrate_kbps: bitrate_kbps.unwrap_or(20_000),
        codec: codec.unwrap_or(1),
        codec_mask,
        quality_percent: quality.unwrap_or(72).min(95),
        flags: (if match_refresh.unwrap_or(false) {
            HELLO_FLAG_MATCH_REFRESH
        } else {
            0
        }) | (if is_takeover { HELLO_FLAG_TAKEOVER } else { 0 }),
        // Paired UDP is authenticated with a key derived from the pairing token.
        udp: matches!(transport.as_deref(), Some("udp" | "auto")),
        resume_token,
    };
    let preconnected = if is_takeover {
        None
    } else {
        let mut guard = state.preconnected.lock().await;
        if let Some(entry) = guard.as_ref()
            && entry.address == address
            && entry.created_at.elapsed() < Duration::from_millis(3000)
        {
            guard.take()
        } else {
            None
        }
    };

    let (
        OpenedSession {
            info,
            read_half,
            mut write_half,
            udp,
            host_key,
            one_off,
        },
        was_preconnected,
    ) = match preconnected {
        Some(entry) => {
            tracing::info!(%address, "reusing pre-connected stream (Phase 2 D8)");
            (entry.opened, true)
        }
        None => (
            open_with_fallback(
                &address,
                &request,
                pairing_key.as_ref(),
                device_runtime.as_ref(),
                one_off,
            )
            .await
            .map_err(|error| {
                let message = error.message();
                crate::app_log::append(&format!("connect refused/failed: {message}"));
                message
            })?,
            false,
        ),
    };

    tracing::info!(
        %address,
        width = info.width,
        height = info.height,
        fps = info.fps,
        codec = %info.codec,
        transport = %info.transport,
        "OynaStream host connected"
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
    tokio::spawn(async move {
        while let Some(packet) = rx.recv().await {
            if write_half.write_all(&packet).await.is_err() {
                break;
            }
        }
    });

    if was_preconnected {
        tracing::info!(%address, "activating warmed host encoder (Phase 2 D8)");
        if let Err(error) = tx.send(control_packet(CONTROL_ACTIVATE, 0)).await {
            tracing::warn!(%error, "could not send CONTROL_ACTIVATE to host");
        }
    }

    // Signed introductions and revocations: send ours once the host has the
    // hello, and let the reader apply the host's records below. One-off hosts
    // are outside the group, so nothing is exchanged or stored.
    if !one_off && let (Some(runtime), Some(host_key)) = (device_runtime.as_ref(), host_key) {
        match runtime.records_for(&host_key) {
            Ok(records) => {
                tracing::info!(count = records.len(), "sending signed trust records");
                for record in records {
                    if tx.send(packet(TYPE_TRUST, 0, &record)).await.is_err() {
                        break;
                    }
                }
            }
            Err(error) => tracing::warn!(%error, "could not build trust records"),
        }
    }
    let trust_runtime = if one_off {
        None
    } else {
        device_runtime.clone()
    };

    let metrics: MetricsHandle = Arc::new(StdMutex::new(StreamMetricsState::default()));
    let audio: AudioHandle = Arc::new(StdMutex::new(AudioNegotiation::default()));
    let (reader, udp_reader) = if let Some(udp) = udp {
        // Even when video bypasses TCP via OYN2, the TCP reader must stay
        // alive for audio, clipboard, notices, and capability updates.
        let tcp_reader = spawn_tcp_reader(
            app.clone(),
            read_half,
            Some(on_frame.clone()),
            Arc::clone(&metrics),
            Arc::clone(&audio),
            tx.clone(),
            false,
            stream_id.clone(),
            trust_runtime.clone(),
            address.clone(),
        );
        let udp_reader = spawn_udp_reader(
            app,
            udp,
            tx.clone(),
            on_frame,
            Arc::clone(&metrics),
            stream_id.clone(),
        );
        (tcp_reader, Some(udp_reader))
    } else {
        (
            spawn_tcp_reader(
                app,
                read_half,
                Some(on_frame),
                Arc::clone(&metrics),
                Arc::clone(&audio),
                tx.clone(),
                true,
                stream_id.clone(),
                trust_runtime,
                address.clone(),
            ),
            None,
        )
    };
    let clock_reader = spawn_clock(tx.clone());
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
            reader,
            udp_reader,
            clock_reader,
            metrics,
            paused: Arc::new(AtomicBool::new(false)),
        },
    );
    if let Some(previous) = replaced {
        previous.reader.abort();
        previous.clock_reader.abort();
        if let Some(udp_reader) = previous.udp_reader {
            udp_reader.abort();
        }
    }

    Ok(info)
}

#[tauri::command]
pub(crate) async fn disconnect_oyna_stream(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id);
    let native = key == DEFAULT_STREAM;
    if let Some(connection) = state.inner.lock().await.remove(&key) {
        connection.reader.abort();
        connection.clock_reader.abort();
        if let Some(udp_reader) = connection.udp_reader {
            udp_reader.abort();
        }
    }
    if native {
        crate::native_video::reset_stream();
    }
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn pre_connect_oyna_stream(
    app: AppHandle,
    state: tauri::State<'_, StreamManager>,
    devices: tauri::State<'_, DeviceState>,
    host: String,
    port: u16,
    pairing_key: Option<String>,
    transport: Option<String>,
    codec: Option<u8>,
    codec_mask: Option<u8>,
) -> Result<bool, String> {
    if oyna_viewer::is_on_battery() {
        tracing::debug!("skipping pre-connect: system running on battery power");
        return Ok(false);
    }

    let address = format!("{host}:{port}");
    {
        let guard = state.preconnected.lock().await;
        if let Some(entry) = guard.as_ref()
            && entry.address == address
            && entry.created_at.elapsed() < Duration::from_millis(3000)
        {
            return Ok(true);
        }
    }

    let pairing_key = pairing_key
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
        .map(PairingKey::parse)
        .transpose()
        .map_err(|error| format!("pairing code: {error}"))?;

    let device_runtime = devices.runtime(&app).ok();

    let request = StreamRequest {
        width: 1920,
        height: 1080,
        fps: 60,
        bitrate_kbps: 20_000,
        codec: codec.unwrap_or(1),
        codec_mask,
        quality_percent: 72,
        flags: HELLO_FLAG_PRECONNECT,
        udp: matches!(transport.as_deref(), Some("udp" | "auto")),
        resume_token: None,
    };

    let opened = open_with_fallback(
        &address,
        &request,
        pairing_key.as_ref(),
        device_runtime.as_ref(),
        false,
    )
    .await
    .map_err(|e| e.message())?;

    tracing::info!(%address, "pre-connected in standby mode (Phase 2 D8)");

    let preconnected_arc = Arc::clone(&state.preconnected);
    let addr_clone = address.clone();
    *state.preconnected.lock().await = Some(PreconnectedSession {
        address,
        opened,
        created_at: Instant::now(),
    });

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(3000)).await;
        let mut guard = preconnected_arc.lock().await;
        if let Some(entry) = guard.as_ref()
            && entry.address == addr_clone
            && entry.created_at.elapsed() >= Duration::from_millis(3000)
        {
            tracing::debug!(address = %addr_clone, "pre-connected stream expired after 3.0 s; dropping");
            let _ = guard.take();
        }
    });

    Ok(true)
}

#[tauri::command]
pub(crate) async fn cancel_pre_connect_oyna_stream(
    state: tauri::State<'_, StreamManager>,
    host: Option<String>,
    port: Option<u16>,
) -> Result<(), String> {
    let mut guard = state.preconnected.lock().await;
    if let Some(entry) = guard.as_ref() {
        if let (Some(h), Some(p)) = (&host, port) {
            let addr = format!("{h}:{p}");
            if entry.address != addr {
                return Ok(());
            }
        }
        tracing::debug!("cancelled pre-connected stream");
        let _ = guard.take();
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_oyna_audio(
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
pub(crate) async fn set_oyna_paused(
    state: tauri::State<'_, StreamManager>,
    paused: bool,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id.clone());
    let guard = state.inner.lock().await;
    if let Some(conn) = guard.get(&key) {
        conn.paused.store(paused, Ordering::Release);
    }
    drop(guard);
    enqueue(
        &state,
        stream_id,
        control_packet(CONTROL_PAUSE, u32::from(paused)),
    )
    .await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn is_oyna_paused(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<bool, String> {
    let key = stream_key(stream_id);
    let guard = state.inner.lock().await;
    Ok(guard
        .get(&key)
        .is_some_and(|c| c.paused.load(Ordering::Acquire)))
}

#[tauri::command]
pub(crate) async fn request_oyna_clipboard(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(CONTROL_CLIPBOARD_READ, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_oyna_clipboard(
    state: tauri::State<'_, StreamManager>,
    text: Option<String>,
    stream_id: Option<String>,
) -> Result<usize, String> {
    let text = match text {
        Some(text) => text,
        None => local_clipboard_text()?,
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
pub(crate) async fn start_oyna_windows_host(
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
            let _ = previous.shutdown_tx.send(true);
            previous.task.abort();
        }

        let bound_port = port.unwrap_or(5901);
        let args = oyna_windows_host::HostArgs {
            bind: "0.0.0.0".to_string(),
            port: bound_port,
            fps: fps.unwrap_or(120),
            bitrate_kbps: bitrate_kbps.unwrap_or(80_000),
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            device: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: max_viewers.unwrap_or(4) as usize,
            require_consent: require_consent.unwrap_or(false),
            view_only: view_only.unwrap_or(false),
            headless: false,
            approvals: None,
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            tracing::info!(bound_port, "OynaStream in-process Windows host starting");
            if let Err(error) = oyna_windows_host::run_with_shutdown(args, shutdown_rx).await {
                tracing::error!(%error, "Windows host task ended with error");
            }
        });

        *guard = Some(ActiveStreamHost { shutdown_tx, task });
        tracing::info!(bound_port, "OynaStream Windows host started in-process");
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn oyna_windows_host_running(
    state: tauri::State<'_, StreamManager>,
) -> Result<bool, String> {
    let guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    Ok(guard.as_ref().is_some_and(|h| !h.task.is_finished()))
}

#[tauri::command]
pub(crate) async fn stop_oyna_windows_host(
    state: tauri::State<'_, StreamManager>,
) -> Result<(), String> {
    let mut guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    if let Some(host) = guard.take() {
        let _ = host.shutdown_tx.send(true);
        host.task.abort();
        tracing::info!("Windows NVENC host stopped");
    }
    Ok(())
}

#[tauri::command]
#[allow(clippy::needless_pass_by_value)]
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
    let path = std::path::PathBuf::from("/tmp/oyna-mac-frame.bmp");
    #[cfg(not(target_os = "macos"))]
    let path = std::env::temp_dir().join("oyna-mac-frame.bmp");
    std::fs::write(&path, &bmp).map_err(|error| format!("write {}: {error}", path.display()))?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub(crate) async fn get_oyna_stream_metrics(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<StreamMetricsSnapshot, String> {
    let key = stream_key(stream_id);
    let guard = state.inner.lock().await;
    let Some(connection) = guard.get(&key) else {
        return Ok(StreamMetricsSnapshot::default());
    };
    let mut snapshot = connection
        .metrics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot();
    let native = crate::native_video::stats();
    if native.active {
        let dropped = native.frames.saturating_sub(native.presented);
        snapshot.media_path = Some(MediaPathStats {
            cpu_pixel_bytes: native.cpu_pixel_bytes.unwrap_or(0),
            gpu_copies: native.gpu_copies.unwrap_or(1),
            blocking_waits: native.blocking_waits.unwrap_or(0),
            bitstream_bytes: native.bitstream_bytes.unwrap_or(0),
            allocations: 0,
            frames_waiting_for_present: u32::try_from(native.frames.saturating_sub(native.decoded))
                .unwrap_or(0),
            dropped_frames: native.dropped_frames.unwrap_or(dropped),
            audio_underruns: native.audio_underruns.unwrap_or(0),
            decode_ms: native.decode_ms.unwrap_or(0.0),
            present_latency_ms: native.present_latency_ms,
            present_jitter_ms: native.present_jitter_ms.unwrap_or(0.0),
            presentation_gaps: native.presentation_gaps.unwrap_or(native.failures),
        });
    }
    Ok(snapshot)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_oyna_pointer(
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
pub(crate) async fn send_oyna_key(
    state: tauri::State<'_, StreamManager>,
    app_state: tauri::State<'_, crate::AppState>,
    dom_code: String,
    key_char: Option<String>,
    down: bool,
    stream_id: Option<String>,
) -> Result<(), String> {
    // Honour the same Ctrl/Cmd swap setting the RFB viewport uses, so the
    // toggle stays meaningful inside the OynaStream overlay.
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
pub(crate) async fn send_oyna_keysym(
    state: tauri::State<'_, StreamManager>,
    down: bool,
    keysym: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, key_packet(down, keysym)).await;
    Ok(())
}

/// Plays a system shortcut (Mission Control, Task View, ...) as a timed key chord.
#[tauri::command]
pub(crate) async fn send_oyna_gesture(
    state: tauri::State<'_, StreamManager>,
    gesture: MacSystemGesture,
    stream_id: Option<String>,
) -> Result<(), String> {
    for step in MacInputBridge::synthesize_gesture(gesture) {
        enqueue(
            &state,
            stream_id.clone(),
            key_packet(step.down, step.keysym),
        )
        .await;
        let pause = if step.down { 18 } else { 12 };
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_oyna_gamepad(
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
pub(crate) async fn request_oyna_keyframe(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(1, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_oyna_bitrate(
    state: tauri::State<'_, StreamManager>,
    bitrate_kbps: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(2, bitrate_kbps)).await;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use oyna_transport::AudioFrame;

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
        assert_eq!(&packet[0..4], MAGIC);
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
        let request = oyna_transport::NackRequest::whole_frame(5, 0);
        let encoded = encode_nack(&request).expect("encode");

        let start = Instant::now();
        assert!(uplink.send(&media, &mut receiver, &encoded, start).await);
        uplink.flush(&media, start).await;
        assert_eq!(uplink.resends.len(), 1, "second copy waits");
        uplink.flush(&media, start + UPLINK_RESEND_DELAY).await;
        assert!(uplink.resends.is_empty());

        let mut opener = oyna_transport::UplinkOpener::from_token(21, &token).expect("opener");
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
        ] {
            assert!(json.get(key).is_some(), "missing {key} in {json}");
        }
    }

    #[test]
    fn media_path_stats_serialize_the_camel_case_contract() {
        let snapshot = StreamMetricsSnapshot {
            media_path: Some(MediaPathStats {
                cpu_pixel_bytes: 128,
                gpu_copies: 1,
                blocking_waits: 0,
                bitstream_bytes: 1024,
                allocations: 4,
                frames_waiting_for_present: 2,
                dropped_frames: 1,
                audio_underruns: 0,
                decode_ms: 1.5,
                present_latency_ms: 2.3,
                present_jitter_ms: 0.4,
                presentation_gaps: 0,
            }),
            ..StreamMetricsSnapshot::default()
        };
        let json = serde_json::to_value(&snapshot).expect("serialize");
        let media = json.get("mediaPath").expect("mediaPath present");
        for key in [
            "cpuPixelBytes",
            "gpuCopies",
            "blockingWaits",
            "bitstreamBytes",
            "allocations",
            "framesWaitingForPresent",
            "droppedFrames",
            "audioUnderruns",
            "decodeMs",
            "presentLatencyMs",
            "presentJitterMs",
            "presentationGaps",
        ] {
            assert!(media.get(key).is_some(), "missing {key} in {media}");
        }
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

    #[test]
    fn the_refusal_message_is_the_one_every_viewer_shows() {
        assert_eq!(
            HOST_TOO_OLD_MESSAGE,
            "This host is running an old, insecure version. Update it."
        );
        assert_eq!(OpenFailure::HostTooOld.message(), HOST_TOO_OLD_MESSAGE);
    }

    #[test]
    fn a_protocol_failure_means_a_plaintext_host() {
        assert!(failure_means_host_is_too_old(&DeviceError::Io(
            std::io::Error::from(std::io::ErrorKind::UnexpectedEof)
        )));
        assert!(failure_means_host_is_too_old(&DeviceError::Protocol(
            "not TLS"
        )));
        assert!(failure_means_host_is_too_old(&DeviceError::Timeout));
        assert!(!failure_means_host_is_too_old(&DeviceError::Declined));
        assert!(tls_error_means_too_old("invalid message type"));
        assert!(!tls_error_means_too_old(
            "received fatal alert: certificate_required"
        ));
        assert!(!tls_error_means_too_old(
            "invalid peer certificate: UnknownIssuer"
        ));
    }

    /// A viewer with neither a device identity nor a long code used to fall
    /// back to plaintext. It must now refuse without opening a connection, so
    /// the mock plain host below never sees an accept (plan 13 SEC1).
    #[tokio::test]
    async fn refuses_a_host_without_device_or_long_code_before_connecting() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind a mock host");
        let address = listener.local_addr().expect("mock address").to_string();
        let request = StreamRequest {
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8_000,
            codec: 1,
            codec_mask: Some(0b111),
            quality_percent: 72,
            flags: 0,
            udp: true,
            resume_token: None,
        };
        let Err(failure) = open_session(&address, &request, None, None, false).await else {
            panic!("a host with no device session or long code must be refused");
        };
        assert!(matches!(failure, OpenFailure::HostTooOld));
        assert_eq!(failure.message(), HOST_TOO_OLD_MESSAGE);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), listener.accept())
                .await
                .is_err(),
            "the refusal must not open a TCP stream"
        );
    }
}
