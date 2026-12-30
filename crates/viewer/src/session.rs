//! One session's tasks, and the handle a shell drives it with.
//!
//! A session is a set of tasks on the caller's tokio runtime:
//!
//! ```text
//! SessionHandle ─► queue ─► writer ─► socket
//!                            clock  ─► ping every 250 ms
//!              socket ─► reader ─► SessionSink (video/audio/text/capabilities)
//!                      └─► udp    ─► OYN2 reassembly, NACK, feedback
//!                     stall       ─► CloseReason::Stalled after 1.5 s of silence
//!                                        │
//!                              resumer ──┴─► a new link, or the end
//! ```
//!
//! The handle is the only thing the shell has to hold, and it survives a
//! reconnect: a drop replaces the *link* (socket, queues, watchdog) while the
//! handle, the sink, the metrics and the negotiated audio stay. Plan 18 part A
//! owns the retry schedule ([`crate::resume`]); this module owns the link and
//! the hand-over between links.
//!
//! Every task of a link ends when that link's close signal flips, so a wedged
//! host cannot keep the process alive. `on_closed` is emitted exactly once, and
//! only when the session is really over: a network blip is a resume, not a
//! close.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use oyna_device::DeviceRuntime;
use oyna_protocol::gamepad::{GamepadState, PadAttach, PadDetach, PadKind, Rumble};
use oyna_protocol::{
    CONTROL_AUDIO, CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES, CONTROL_REQUEST_KEYFRAME,
    CONTROL_SELECT_DISPLAY, CONTROL_SET_BITRATE, ControlEvent, DisplayCapability, ModePolicy,
    ModeSource, MouseAction, SessionMode, SetDisplay, SetMode, TYPE_CLIPBOARD, packet, ping_packet,
};
use oyna_transport::Receiver;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::UdpSocket;
use tokio::sync::{Notify, mpsc, watch};
use tokio::time::MissedTickBehavior;

use crate::audio::{AudioNegotiation, UdpAudio};
use crate::error::ViewerError;
use crate::files::{FileLink, FileSendOptions, FileTransfer, FileTransferListener, Outgoing};
use crate::gamepad::{
    GyroConfig, GyroSample, PadMapper, PadScheduler, RawPad, RumbleIn, truncate_pad_name,
};
use crate::input::{InputRequest, InputStats, PointerEvent, RelativeTotals, key_packet};
use crate::input_udp::{INPUT_QUEUE, InputChannel, InputCounters};
use crate::latency::{InputToPhoton, InputToPhotonSample};
use crate::metrics::{ClientClock, StreamMetrics, StreamMetricsSnapshot};
use crate::sink::{
    CloseReason, HostDisplay, HostFeatures, HostFiles, HostGame, HostGamepad, MediaTransport,
    SessionSink, StreamInfo,
};

/// How many outgoing packets may wait for the socket before input is dropped.
const WRITE_QUEUE: usize = 64;
/// How often the clock task pings the host.
///
/// Half the stall window, so a session whose host has nothing to send (a paused
/// screen, a static desktop) still answers inside the window: a pong is a
/// packet, and the watchdog counts every packet of every kind.
const PING_INTERVAL: Duration = Duration::from_millis(250);
/// How long a session may go without a single packet before it is a drop.
///
/// A host that has to restart capture and the encoder on a resume blocks its
/// control reader for around 600 ms, and a static desktop sends no video at all,
/// so pings are the only traffic keeping the link alive. A 500 ms window made a
/// restart look like a dead link and the client resumed again immediately:
/// measured as a one-second resume loop on a still screen, which the person saw
/// as a freeze that only ended when they moved something.
const STALL_TIMEOUT: Duration = Duration::from_millis(1500);
/// How often the stall watchdog looks at the clock.
const STALL_TICK: Duration = Duration::from_millis(50);
/// How often the pad task looks at the schedule while a pad is attached.
///
/// One millisecond is the plan's coalescing window for a 1 kHz controller; the
/// task sleeps on [`SessionShared::pads_notify`] instead when no pad is
/// attached and no motor is running.
const PAD_TICK: Duration = Duration::from_millis(1);
/// How long the idle pad task waits before it looks again.
///
/// A resume re-attaches every pad from the new link's task, so this only has to
/// notice a pad the shell attached while the task was asleep.
const PAD_IDLE: Duration = Duration::from_millis(250);
/// How often the mode task checks the ten-second rule (Phase 3 plan 02 M4).
///
/// The rule is ten seconds long, so a second of granularity is a tenth of the
/// answer; anything finer would be a wake-up per frame for no benefit.
const MODE_TICK: Duration = Duration::from_secs(1);

/// The control stream of a session, before it is split into tasks.
pub(crate) trait LinkStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> LinkStream for T {}

pub(crate) type BoxedStream = Box<dyn LinkStream>;
pub(crate) type BoxedReadHalf = ReadHalf<BoxedStream>;
pub(crate) type BoxedWriteHalf = WriteHalf<BoxedStream>;

/// An OYN2 receiver and the socket its datagrams arrive on.
pub(crate) struct UdpSession {
    pub(crate) socket: UdpSocket,
    pub(crate) receiver: Receiver,
    /// The host sender's address when it accepts sealed uplink NACKs.
    pub(crate) uplink_target: Option<SocketAddr>,
    /// Authenticates the host's sealed `InputAck` and `Rumble` datagrams
    /// (plan 10, Phase 3 plan 03).
    pub(crate) control_opener: Option<crate::input_udp::ControlOpener>,
    pub(crate) _qos_guard: Option<oyna_transport::qos_windows::QosFlowGuard>,
    /// One frame's duration, from the hello ACK. The NACK window is capped to
    /// it at 120 fps and above (Phase 3 plan 02 M2).
    pub(crate) frame_interval: Option<Duration>,
}

/// A negotiated session that has not started its tasks yet.
pub(crate) struct OpenedSession {
    /// HELLO requested paused video and ACTIVATE has not been written yet.
    pub(crate) standby: bool,
    pub(crate) info: StreamInfo,
    pub(crate) read_half: BoxedReadHalf,
    pub(crate) write_half: BoxedWriteHalf,
    pub(crate) udp: Option<UdpSession>,
    pub(crate) device: Option<Arc<DeviceRuntime>>,
    /// The host's device key for a trusted session, which a `wake` capability
    /// is stored against.
    pub(crate) host_key: Option<[u8; 32]>,
    pub(crate) wifi_guard: Option<oyna_transport::wifi_windows::WlanMediaStreamingGuard>,
}

/// One connection's state: the socket's queues, its watchdog clock and the
/// facts that only that handshake produced.
///
/// A drop replaces this whole value, which is why the handle can outlive it.
pub(crate) struct SessionLink {
    pub(crate) tx: mpsc::Sender<Vec<u8>>,
    /// File data has its own queue so the writer can keep input ahead of it
    /// (plan 06 section C, "Fairness on the single TCP connection").
    file_tx: mpsc::Sender<Vec<u8>>,
    /// Flips when this link ends for any reason.
    close: watch::Sender<bool>,
    info: StreamInfo,
    device: Option<Arc<DeviceRuntime>>,
    host_key: Option<[u8; 32]>,
    /// Why this link stopped, when a task (the watchdog, the UDP socket)
    /// noticed rather than the reader.
    failure: Mutex<Option<CloseReason>>,
    /// When the last packet of any kind arrived.
    last_rx: Mutex<Instant>,
    /// Whether this link already reported its end to the session, so the reader
    /// and the OYN2 task cannot report the same drop twice.
    reported: AtomicBool,
    /// The plan 10 input queue, when this link has a sealed OYN2 uplink.
    input_tx: Option<mpsc::Sender<InputRequest>>,
    /// Live counters for [`SessionHandle::input_stats`]; always present so a
    /// TCP-only link reports a sensible zero snapshot.
    input_counters: Arc<InputCounters>,
    /// Running totals for pointer-locked motion (Phase 3 plan 03).
    ///
    /// Per link, because the host's per-stream total starts at zero with its
    /// session: a resume is a new host session, so the viewer's counter starts
    /// again too and no motion is applied twice.
    relative_totals: Mutex<RelativeTotals>,
    /// Fallback to TCP video (Phase 2 D7).
    tcp_fallback: AtomicBool,
    /// Whether the game on the host has taken the mouse (Phase 3 plan 07 M6).
    ///
    /// Per link, like the relative totals: a resume is a new host session, and
    /// the host re-reports the state when it changes.
    cursor_captured: AtomicBool,
    /// Windows WLAN background scan suppression during session (Plan 10 N1 / M4).
    _wifi_guard: Option<oyna_transport::wifi_windows::WlanMediaStreamingGuard>,
}

impl SessionLink {
    /// A link nothing can reach, used only as the slot's value before the first
    /// real link is installed.
    fn placeholder(info: StreamInfo) -> Self {
        let (close, _) = watch::channel(false);
        Self {
            tx: mpsc::channel(1).0,
            file_tx: mpsc::channel(1).0,
            close,
            info,
            device: None,
            host_key: None,
            failure: Mutex::new(None),
            last_rx: Mutex::new(Instant::now()),
            reported: AtomicBool::new(true),
            input_tx: None,
            input_counters: Arc::new(InputCounters::default()),
            relative_totals: Mutex::new(RelativeTotals::default()),
            tcp_fallback: AtomicBool::new(false),
            cursor_captured: AtomicBool::new(false),
            _wifi_guard: None,
        }
    }

    fn watch_close(&self) -> watch::Receiver<bool> {
        self.close.subscribe()
    }

    fn is_closed(&self) -> bool {
        *self.close.borrow()
    }

    fn close(&self) {
        self.close.send_replace(true);
    }

    /// Records whether the game on the host has taken the mouse, reporting
    /// whether it changed (Phase 3 plan 07 M6).
    pub(crate) fn set_cursor_captured(&self, captured: bool) -> bool {
        self.cursor_captured.swap(captured, Ordering::AcqRel) != captured
    }

    /// Whether the game on the host has taken the mouse.
    pub(crate) fn cursor_captured(&self) -> bool {
        self.cursor_captured.load(Ordering::Acquire)
    }

    /// Queue one prepared OYN1 frame. A full queue drops it: input must never
    /// block the UI thread, and a stale move is worthless.
    pub(crate) fn enqueue(&self, packet: Vec<u8>) {
        if let Err(error) = self.tx.try_send(packet) {
            tracing::debug!(?error, "outgoing packet dropped");
        }
    }

    /// Queue one prepared OYN1 frame, reporting whether it was accepted. The
    /// plan 10 TCP mirror uses this: an event whose mirror cannot be queued
    /// stays in the UDP window instead of being silently lost.
    pub(crate) fn try_enqueue(&self, packet: Vec<u8>) -> bool {
        match self.tx.try_send(packet) {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(?error, "outgoing packet dropped");
                false
            }
        }
    }

    /// The host advertised `udpInput` (and the capabilities arrived). Input
    /// moves to the sequenced path until the session gives it up.
    pub(crate) fn enable_udp_input(&self) -> bool {
        if self.input_tx.is_none() || self.input_counters.fallback.load(Ordering::Relaxed) {
            return false;
        }
        self.input_counters.enabled.store(true, Ordering::Relaxed);
        true
    }

    /// Input is TCP-only again: the host withdrew `udpInput`, or the UDP path
    /// never answered.
    pub(crate) fn disable_udp_input(&self) {
        self.input_counters.enabled.store(false, Ordering::Relaxed);
    }

    #[must_use]
    pub(crate) fn udp_input_ready(&self) -> bool {
        self.input_counters.enabled.load(Ordering::Relaxed)
    }

    /// Queues one shell event for the sequenced path. `false` when the queue is
    /// full (the caller falls back to the reliable OYN1 packet).
    pub(crate) fn try_send_input(&self, request: InputRequest) -> bool {
        let Some(tx) = self.input_tx.as_ref() else {
            return false;
        };
        match tx.try_send(request) {
            Ok(()) => true,
            Err(error) => {
                tracing::debug!(?error, "input queue full");
                self.input_counters.dropped.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    #[must_use]
    pub(crate) fn input_stats(&self) -> InputStats {
        self.input_counters.snapshot()
    }

    /// Adds one pointer-locked delta to this link's running total.
    ///
    /// Returns the new totals and the motion this report contributed, which is
    /// what the legacy path sends as a signed delta. The counter advances even
    /// when the queue is full, so the next event carries the motion instead of
    /// losing it.
    pub(crate) fn add_relative(&self, dx: i16, dy: i16) -> ((i32, i32), (i16, i16)) {
        self.relative_totals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add(dx, dy)
    }

    /// Applies a sensitivity to this link's totals (Phase 3 plan 07 M1).
    pub(crate) fn set_relative_sensitivity(&self, sensitivity: f32) {
        self.relative_totals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_sensitivity(sensitivity);
    }

    /// The counters the OYN2 task updates and the handle reads.
    #[must_use]
    pub(crate) fn input_counters(&self) -> &Arc<InputCounters> {
        &self.input_counters
    }

    pub(crate) fn file_queue(&self) -> mpsc::Sender<Vec<u8>> {
        self.file_tx.clone()
    }

    pub(crate) fn send_control(&self, command: u8, value: u32) {
        self.enqueue(ControlEvent { command, value }.packet());
    }

    pub(crate) fn request_keyframe(&self) {
        self.send_control(CONTROL_REQUEST_KEYFRAME, 0);
    }

    pub(crate) fn info(&self) -> StreamInfo {
        self.info
    }

    pub(crate) fn media(&self) -> MediaTransport {
        if self.tcp_fallback.load(Ordering::Relaxed) {
            MediaTransport::Tcp
        } else {
            self.info.media
        }
    }

    /// Triggers automatic fallback from UDP video to TLS TCP video (Phase 2 D7).
    pub(crate) fn trigger_tcp_fallback(&self, sink: &dyn SessionSink) {
        if self.info.media == MediaTransport::Udp && !self.tcp_fallback.swap(true, Ordering::SeqCst)
        {
            tracing::info!("Switching session to TCP video fallback (Phase 2 D7)");
            self.send_control(oyna_protocol::CONTROL_FALLBACK_TCP, 0);
            self.request_keyframe();
            sink.on_notice("Using a slower connection");
        }
    }

    pub(crate) fn device(&self) -> Option<&Arc<DeviceRuntime>> {
        self.device.as_ref()
    }

    pub(crate) fn host_key(&self) -> Option<&[u8; 32]> {
        self.host_key.as_ref()
    }

    /// A packet arrived on this link, of any kind.
    pub(crate) fn note_rx(&self) {
        *self.last_rx.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn silent_for(&self) -> Duration {
        self.last_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .elapsed()
    }

    /// Record why this link stopped, then end it.
    pub(crate) fn fail(&self, reason: CloseReason) {
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = Some(reason);
        self.close();
    }

    fn take_failure(&self) -> Option<CloseReason> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// State shared by every task and the handle, and kept across a resume.
/// A copy of the input-to-photon measurement, for the shell's indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputToPhotonSnapshot {
    /// The most recent measurement.
    pub last: Option<InputToPhotonSample>,
    /// How many measurements the percentiles are over.
    pub samples: usize,
    /// The median of the window.
    pub p50: Option<Duration>,
    /// The 95th percentile of the window.
    pub p95: Option<Duration>,
}

/// How many input send times are remembered for the input-to-photon
/// measurement. At a thousand events per second this is a quarter of a second,
/// far longer than any plausible latency.
const INPUT_SENT_HISTORY: usize = 256;

pub(crate) struct SessionShared {
    /// The live connection. Swapped by the resumer; every other task reads it.
    link: RwLock<Arc<SessionLink>>,
    pub(crate) clock: ClientClock,
    metrics: Mutex<StreamMetrics>,
    audio: Mutex<AudioNegotiation>,
    /// The last capabilities document, for the file sender's limits.
    features: Mutex<Option<HostFeatures>>,
    /// The session's one file transfer at a time.
    file_link: FileLink,
    /// Transfer ids for this session, starting at one.
    transfers: AtomicU32,
    /// The shell's callbacks. Kept here so the resumer can pass it on and so
    /// the one terminal `on_closed` has somewhere to go.
    sink: Arc<dyn SessionSink>,
    /// Set when the session is really over; `is_closed` reports it.
    finished: AtomicBool,
    /// Set when the shell closed the handle, which stops the resumer.
    stop: watch::Sender<bool>,
    /// A drop the resumer should act on.
    drops: mpsc::Sender<CloseReason>,
    /// Latest resume token received from the host (Phase 2 D8 / SC2).
    resume_token: Mutex<Option<[u8; oyna_protocol::RESUME_TOKEN_LEN]>>,
    /// Pre-connected standby session (Phase 2 D8).
    preconnected: AtomicBool,
    /// Whether the session is currently paused on the host (Phase 2 D5).
    paused: AtomicBool,
    /// The pads this viewer holds (Phase 3 plan 03).
    ///
    /// Kept across a resume: a new link re-attaches the same pads so the host
    /// rebuilds the same player slots.
    pads: Mutex<PadScheduler>,
    /// The rumble the host asked for, with the ttl that ends it.
    rumble: Mutex<RumbleIn>,
    /// One mapper per attached pad (Phase 3 plan 05 M1): the platform adapter
    /// hands over raw values and this produces the wire snapshot.
    mappers: Mutex<std::collections::BTreeMap<u8, PadMapper>>,
    /// Wakes the pad task when a pad is attached, updated or detached.
    pads_notify: Notify,
    /// The Desk/Game state (Phase 3 plan 02 M4).
    mode: Mutex<ModeState>,
    /// The pointer sensitivity the shell set (Phase 3 plan 07 M1).
    ///
    /// Per session, not per link: a resume keeps the person's setting, and the
    /// new link's totals pick it up when they are created.
    pointer_sensitivity: AtomicU32,
    /// When each recent input sequence left this machine, oldest first.
    ///
    /// Kept past the acknowledgement: a frame tagged with a sequence arrives
    /// after the host has already acked it, and the input-to-photon measurement
    /// needs the send time then (Phase 3 plan 14 M7).
    input_sent: Mutex<std::collections::VecDeque<(u32, Instant)>>,
    /// The rolling input-to-photon measurement.
    input_to_photon: Mutex<InputToPhoton>,
}

impl SessionShared {
    /// The live link.
    pub(crate) fn link(&self) -> Arc<SessionLink> {
        Arc::clone(&self.link.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Records that input `seq` left this machine at `at`.
    ///
    /// Called for every sequenced input event, whether or not the host ever
    /// acknowledges it: an unacknowledged input still produced a frame.
    pub(crate) fn note_input_sent(&self, seq: u32, at: Instant) {
        let mut sent = self
            .input_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if sent.len() >= INPUT_SENT_HISTORY {
            sent.pop_front();
        }
        sent.push_back((seq, at));
    }

    /// Records that a frame tagged with `input_seq` is ready to be shown.
    ///
    /// Returns the measurement, or `None` when the frame carried no tag (desk
    /// mode, or a host that does not tag) or when the send time has already
    /// fallen out of the history.
    pub(crate) fn note_frame_ready(
        &self,
        input_seq: Option<u32>,
        at: Instant,
    ) -> Option<InputToPhotonSample> {
        let seq = input_seq?;
        let sent_at = self
            .input_sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(candidate, _)| *candidate == seq)
            .map(|(_, at)| *at)?;
        let latency = at.saturating_duration_since(sent_at);
        Some(
            self.input_to_photon
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record(seq, latency),
        )
    }

    /// The rolling input-to-photon measurement.
    pub(crate) fn input_to_photon(&self) -> MutexGuard<'_, InputToPhoton> {
        self.input_to_photon
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Records whether the game on the host has taken the mouse, reporting
    /// whether it changed (Phase 3 plan 07 M6).
    pub(crate) fn set_cursor_captured(&self, captured: bool) -> bool {
        self.link().set_cursor_captured(captured)
    }

    fn install(&self, link: Arc<SessionLink>) {
        *self.link.write().unwrap_or_else(PoisonError::into_inner) = link;
    }

    pub(crate) fn sink(&self) -> &Arc<dyn SessionSink> {
        &self.sink
    }

    pub(crate) fn metrics(&self) -> MutexGuard<'_, StreamMetrics> {
        self.metrics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn audio(&self) -> MutexGuard<'_, AudioNegotiation> {
        self.audio.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue one prepared OYN1 frame on the live link.
    pub(crate) fn enqueue(&self, packet: Vec<u8>) {
        self.link().enqueue(packet);
    }

    /// The Desk/Game state.
    pub(crate) fn mode(&self) -> MutexGuard<'_, ModeState> {
        self.mode.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the host offers game mode at all.
    ///
    /// Without the capability the viewer hides the switch and never sends
    /// `SET_MODE`, so a host that cannot apply the settings is never asked to.
    pub(crate) fn game_offered(&self) -> bool {
        self.features()
            .and_then(|features| features.game)
            .is_some_and(crate::sink::HostGame::is_usable)
    }

    /// Applies one `SET_MODE` from the host and tells the shell when it moved.
    ///
    /// The host is the authority: it runs the same table and confirms with the
    /// same command, so the viewer applies the confirmation rather than
    /// guessing. Returns the confirmed mode when it changed.
    pub(crate) fn apply_host_mode(&self, command: SetMode, now_ms: u64) -> Option<SessionMode> {
        self.mode().confirm(command.mode, command.source, now_ms)
    }

    /// The pointer sensitivity in force.
    pub(crate) fn pointer_sensitivity(&self) -> f32 {
        f32::from_bits(self.pointer_sensitivity.load(Ordering::Relaxed))
    }

    /// Sets the pointer sensitivity, on this session and on the live link.
    pub(crate) fn set_pointer_sensitivity(&self, sensitivity: f32) {
        let clamped = crate::input::clamp_pointer_sensitivity(sensitivity);
        self.pointer_sensitivity
            .store(clamped.to_bits(), Ordering::Relaxed);
        self.link().set_relative_sensitivity(clamped);
    }

    /// Milliseconds since this session started, the clock the rule table uses.
    pub(crate) fn session_ms(&self) -> u64 {
        self.clock.now_us() / 1_000
    }

    /// The control queue, for the file sender's offer.
    pub(crate) fn control_queue(&self) -> mpsc::Sender<Vec<u8>> {
        self.link().tx.clone()
    }

    /// The low-priority queue file data travels on.
    pub(crate) fn file_queue(&self) -> mpsc::Sender<Vec<u8>> {
        self.link().file_queue()
    }

    pub(crate) fn file_link(&self) -> &FileLink {
        &self.file_link
    }

    /// A receiver that flips to `true` when the live link ends. A file transfer
    /// does not survive a drop, so it watches the link it started on.
    pub(crate) fn watch_close(&self) -> watch::Receiver<bool> {
        self.link().watch_close()
    }

    /// A receiver that flips to `true` when the session is over, not merely
    /// between links.
    pub(crate) fn watch_stop(&self) -> watch::Receiver<bool> {
        self.stop.subscribe()
    }

    /// The last capabilities document, if one arrived.
    pub(crate) fn features(&self) -> Option<HostFeatures> {
        self.features
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Remembers the host's capabilities for the file sender.
    pub(crate) fn note_features(&self, features: &HostFeatures) {
        *self.features.lock().unwrap_or_else(PoisonError::into_inner) = Some(features.clone());
    }

    /// The next transfer id for this session.
    pub(crate) fn next_transfer_id(&self) -> u32 {
        let id = self.transfers.fetch_add(1, Ordering::Relaxed);
        if id == 0 { 1 } else { id }
    }

    /// Remembers the latest resume token received from the host (Phase 2 D8 / SC2).
    pub(crate) fn save_resume_token(&self, token: [u8; oyna_protocol::RESUME_TOKEN_LEN]) {
        *self
            .resume_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(token);
    }

    /// Takes the resume token to use for reconnecting after a drop.
    pub(crate) fn take_resume_token(&self) -> Option<[u8; oyna_protocol::RESUME_TOKEN_LEN]> {
        self.resume_token
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Triggers automatic fallback from UDP to TLS TCP video on the live link (Phase 2 D7).
    pub(crate) fn trigger_tcp_fallback(&self) {
        self.link().trigger_tcp_fallback(&*self.sink);
    }

    pub(crate) fn send_control(&self, command: u8, value: u32) {
        self.enqueue(ControlEvent { command, value }.packet());
    }

    pub(crate) fn request_keyframe(&self) {
        self.send_control(CONTROL_REQUEST_KEYFRAME, 0);
    }

    /// Record the host's Opus offer and renegotiate when the choice changes.
    pub(crate) fn note_host_opus(&self, host_opus: bool) {
        let pending = self.audio().note_host_opus(host_opus);
        if let Some(value) = pending {
            self.send_control(CONTROL_AUDIO, value);
        }
    }

    /// What `helloAck` agreed to on the live link.
    pub(crate) fn info(&self) -> StreamInfo {
        self.link().info()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    /// End the session for good: close the live link, stop the resumer and tell
    /// the shell once.
    pub(crate) fn finish(&self, reason: &CloseReason) {
        if self.finished.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stop.send_replace(true);
        self.link().close();
        tracing::info!(%reason, "session closed");
        self.sink.on_closed(reason);
    }

    /// The shell asked to close. `on_closed(CloseReason::Closed)` follows at
    /// once, so a shell never has to wait for a task to notice.
    pub(crate) fn close(&self) {
        self.finish(&CloseReason::Closed);
    }

    /// The pads this viewer holds.
    pub(crate) fn pads(&self) -> MutexGuard<'_, PadScheduler> {
        self.pads.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the pad task has anything to do: a pad to schedule or a motor to
    /// stop when its ttl passes.
    pub(crate) fn pads_active(&self) -> bool {
        !self.pads().is_empty() || self.rumble().is_active()
    }

    /// The rumble state.
    pub(crate) fn rumble(&self) -> MutexGuard<'_, RumbleIn> {
        self.rumble.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies one rumble command and tells the shell what to drive.
    ///
    /// The lock is released before the sink is called: a shell may call back
    /// into the session from a callback.
    pub(crate) fn apply_rumble(&self, command: Rumble, now: Instant) {
        let drive = self.rumble().apply(command, now);
        if let Some((pad, low, high)) = drive {
            self.sink.on_rumble(pad, low, high);
        }
    }

    /// Stops every motor whose ttl has passed, and returns the stops to drive.
    pub(crate) fn expire_rumble(&self, now: Instant) -> Vec<(u8, u16, u16)> {
        self.rumble().expire(now)
    }

    /// Stops one pad's motors, for a detach.
    pub(crate) fn stop_rumble(&self, pad: u8) -> Option<(u8, u16, u16)> {
        self.rumble().stop(pad)
    }

    /// The mappers of the attached pads.
    pub(crate) fn mappers(&self) -> MutexGuard<'_, std::collections::BTreeMap<u8, PadMapper>> {
        self.mappers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The viewer's Desk/Game state (Phase 3 plan 02 M4).
///
/// Two things, deliberately: the shared rule table, which records what this
/// viewer asked for and why, and the mode the host confirmed. The shell's
/// settings follow the confirmed mode, so a host that cannot apply a change
/// never leaves the viewer ahead of it.
pub(crate) struct ModeState {
    policy: ModePolicy,
    confirmed: SessionMode,
}

impl ModeState {
    /// Desk mode, nothing asked for, nothing confirmed.
    pub(crate) fn new() -> Self {
        Self {
            policy: ModePolicy::new(),
            confirmed: SessionMode::Desk,
        }
    }

    /// The mode the host confirmed; this is what the shell applies.
    pub(crate) const fn mode(&self) -> SessionMode {
        self.confirmed
    }

    /// Whether a person pinned the mode.
    pub(crate) const fn pinned(&self) -> bool {
        self.policy.pinned()
    }

    /// Records a request and returns the mode to send, if it moved the table.
    ///
    /// The confirmed mode does not move here: the host answers with the same
    /// command and [`ModeState::confirm`] is what the shell hears about.
    pub(crate) fn request(
        &mut self,
        mode: SessionMode,
        source: ModeSource,
        now_ms: u64,
    ) -> Option<SessionMode> {
        self.policy.apply(mode, source, now_ms)
    }

    /// Applies the host's confirmation. Returns the confirmed mode when it
    /// changed, which is when the shell's settings have to move.
    pub(crate) fn confirm(
        &mut self,
        mode: SessionMode,
        source: ModeSource,
        now_ms: u64,
    ) -> Option<SessionMode> {
        self.policy.apply(mode, source, now_ms);
        let agreed = self.policy.mode();
        if agreed == self.confirmed {
            return None;
        }
        self.confirmed = agreed;
        Some(agreed)
    }

    /// Advances the ten-second rule. Returns the mode to send when it fired.
    pub(crate) fn tick(&mut self, now_ms: u64) -> Option<SessionMode> {
        self.policy.tick(now_ms)
    }

    /// The command that re-announces this viewer's sources on a new link.
    ///
    /// A resume is a new host session with a fresh table, so the viewer repeats
    /// what it knows: a person's pin, or a pad that is still attached.
    pub(crate) fn resync(&self) -> Option<SetMode> {
        if self.policy.pinned() {
            return Some(SetMode {
                mode: self.policy.mode(),
                source: ModeSource::Manual,
            });
        }
        self.policy.controller_connected().then_some(SetMode {
            mode: SessionMode::Game,
            source: ModeSource::ControllerConnected,
        })
    }

    /// Clears a pin ("Auto"). Returns the mode to send, if there was a pin.
    pub(crate) fn clear_pin(&mut self, now_ms: u64) -> Option<SessionMode> {
        if !self.policy.pinned() {
            return None;
        }
        self.policy.clear_pin(now_ms);
        Some(self.policy.mode())
    }
}

/// The shell's control over one running session.
///
/// Cheap to hold and to call: every method either locks a short mutex or tries
/// to push a packet into a bounded queue. Dropping the handle closes the
/// session, so a shell does not have to remember. The handle survives a network
/// blip: plan 18's resumer replaces the link underneath it.
pub struct SessionHandle {
    shared: Arc<SessionShared>,
}

impl std::fmt::Debug for SessionHandle {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SessionHandle")
            .field("info", &self.shared.info())
            .field("closed", &self.shared.is_closed())
            .finish_non_exhaustive()
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl SessionHandle {
    /// What `helloAck` agreed to on the live connection.
    ///
    /// A resume that negotiated something else (a different codec, another
    /// display size) reports the new values here and repeats
    /// [`SessionSink::on_info`].
    #[must_use]
    pub fn info(&self) -> StreamInfo {
        self.shared.info()
    }

    /// Link statistics at this moment.
    #[must_use]
    pub fn metrics(&self) -> StreamMetricsSnapshot {
        self.shared.metrics().snapshot()
    }

    /// Update media path efficiency counters from the hardware presenter (04-M7 / D11).
    pub fn set_media_path_stats(&self, stats: crate::metrics::MediaPathStats) {
        self.shared.metrics().update_media_path(stats);
    }

    /// Send a pointer event. Coordinates are in [`StreamInfo::input_size`].
    ///
    /// When the host offered `udpInput` this travels as a sequenced `InputBatch`
    /// on the OYN2 socket, with a TCP mirror for anything the host does not
    /// acknowledge; otherwise it is the legacy OYN1 type 4 packet.
    ///
    /// Relative motion (pointer lock) is a running total on the sequenced path
    /// (kind 4), so a lost datagram loses no motion, and the legacy signed
    /// delta on the OYN1 path. The two counters are independent, so a link that
    /// switches paths never applies the same motion twice.
    pub fn send_pointer(&self, event: PointerEvent) {
        if self.shared.is_closed() {
            return;
        }
        if event.action != MouseAction::Move {
            tracing::debug!(action = ?event.action, buttons = event.buttons, "viewer: sending a pointer event");
        }
        let link = self.shared.link();
        if event.action == MouseAction::Relative {
            let (dx, dy) = event.relative_delta();
            // The sensitivity and its sub-pixel remainder live with the totals,
            // so both paths scale the same way (Phase 3 plan 07 M1).
            let ((total_x, total_y), (step_x, step_y)) = link.add_relative(dx, dy);
            if link.udp_input_ready() {
                // A full queue drops this event, not the motion: the total has
                // already advanced, so the next one carries it.
                if !link.try_send_input(InputRequest::Relative {
                    total_dx: total_x,
                    total_dy: total_y,
                    buttons: event.buttons,
                }) {
                    tracing::debug!("input queue full; the next relative event carries the motion");
                }
                return;
            }
            link.enqueue(PointerEvent::relative(step_x, step_y, event.buttons).packet());
            return;
        }
        let sequenced = link.udp_input_ready();
        if sequenced && link.try_send_input(InputRequest::Pointer(event)) {
            return;
        }
        if sequenced && event.action == MouseAction::Move {
            // The input queue is full; a superseded move is worthless, and the
            // newest position is already on its way in the next datagram.
            return;
        }
        link.enqueue(event.packet());
    }

    /// The pointer sensitivity applied to pointer-locked motion (Phase 3 plan
    /// 07 M1). Defaults to 1.0.
    #[must_use]
    pub fn pointer_sensitivity(&self) -> f32 {
        self.shared.pointer_sensitivity()
    }

    /// Sets the pointer sensitivity for pointer-locked motion.
    ///
    /// A multiplier on every relative report, clamped to
    /// [`crate::MIN_POINTER_SENSITIVITY`]..=[`crate::MAX_POINTER_SENSITIVITY`].
    /// The sub-pixel remainder is carried, so a slow drag at a sensitivity below
    /// 1.0 still moves the cursor. It applies to both paths and survives a
    /// resume.
    pub fn set_pointer_sensitivity(&self, sensitivity: f32) {
        self.shared.set_pointer_sensitivity(sensitivity);
    }

    /// Send a key press or release with an X11 keysym.
    ///
    /// Sequenced on the UDP path when the host offered it; a full input queue
    /// falls back to the reliable OYN1 packet rather than dropping a key.
    pub fn send_key(&self, down: bool, keysym: u32) {
        if self.shared.is_closed() {
            return;
        }
        // Presence only: the key itself may be a password character.
        tracing::debug!(down, "viewer: sending a key event");
        let link = self.shared.link();
        if link.udp_input_ready() && link.try_send_input(InputRequest::Key { down, keysym }) {
            return;
        }
        link.enqueue(key_packet(down, keysym));
    }

    /// Where this session's input is going, and how it is doing (plan 10).
    #[must_use]
    pub fn input_stats(&self) -> InputStats {
        self.shared.link().input_stats()
    }

    /// The host's `gamepad` object, when it injects virtual pads.
    ///
    /// `None` means a pad this viewer attaches would go nowhere, so a shell
    /// hides its controller UI. The document arrives after the handshake, so a
    /// shell reads this from [`SessionSink::on_capabilities`].
    #[must_use]
    pub fn gamepad_capability(&self) -> Option<HostGamepad> {
        self.shared
            .features()
            .and_then(|features| features.gamepad)
            .filter(|gamepad| gamepad.is_usable())
    }

    /// The session mode the host confirmed (Phase 3 plan 02 M4).
    ///
    /// The shell applies its Desk/Game settings from this, and from
    /// [`SessionSink::on_mode`] when it changes. It stays [`SessionMode::Desk`]
    /// on a host without the `game` capability.
    #[must_use]
    pub fn mode(&self) -> SessionMode {
        self.shared.mode().mode()
    }

    /// Whether a person pinned the mode, so automatic sources are ignored.
    #[must_use]
    pub fn mode_pinned(&self) -> bool {
        self.shared.mode().pinned()
    }

    /// Whether the game on the host has taken the mouse (Phase 3 plan 07 M6).
    ///
    /// True when the host's cursor is hidden *and* confined to a region smaller
    /// than its display. The shell locks the pointer on the next click into the
    /// video while this is true, and gives it back when it turns false. A
    /// manual toggle still wins; see [`auto_relative`].
    #[must_use]
    pub fn cursor_captured(&self) -> bool {
        self.shared.link().cursor_captured()
    }

    /// The displays the host can switch between; empty until it has sent its
    /// capabilities, and one entry or none on a single-screen host.
    #[must_use]
    pub fn displays(&self) -> Vec<HostDisplay> {
        self.shared
            .features()
            .map_or_default(|features| features.displays)
    }

    /// Whether the host offers game mode at all.
    ///
    /// Without it the shell hides the Desk/Game switch: [`SessionHandle::set_mode`]
    /// and [`SessionHandle::clear_mode_pin`] do nothing.
    #[must_use]
    pub fn game_capability(&self) -> Option<HostGame> {
        self.shared
            .features()
            .and_then(|features| features.game)
            .filter(|game| game.is_usable())
    }

    /// Asks the host for a mode, as a person's choice.
    ///
    /// This pins the mode for the session: automatic sources are recorded but
    /// ignored until [`SessionHandle::clear_mode_pin`]. The shell's settings
    /// move when the host confirms, through [`SessionSink::on_mode`].
    ///
    /// Returns `false` when the host does not offer game mode, when the session
    /// is closed, and when the request changed nothing.
    pub fn set_mode(&self, mode: SessionMode) -> bool {
        self.request_mode(mode, ModeSource::Manual)
    }

    /// Hands the mode back to the automatic sources ("Auto").
    ///
    /// Returns `false` when nothing was pinned or the host does not offer game
    /// mode.
    pub fn clear_mode_pin(&self) -> bool {
        if self.shared.is_closed() || !self.shared.game_offered() {
            return false;
        }
        let now_ms = self.shared.session_ms();
        let Some(mode) = self.shared.mode().clear_pin(now_ms) else {
            return false;
        };
        self.shared.enqueue(
            SetMode {
                mode,
                source: ModeSource::Auto,
            }
            .packet(),
        );
        true
    }

    /// Tells the host what the screen showing this session can do (plan 08 M1).
    ///
    /// The host is the only side that cannot see it, and it is what caps the
    /// frame rate: a 60 Hz laptop must not be sent 120 fps. The platform layer
    /// calls this once the session window knows which screen it is on, and
    /// again when the window moves. Returns `false` for a closed session and
    /// for a capability that names no rate, which the host would refuse anyway.
    /// The rolling input-to-photon measurement (Phase 3 plan 14 M7).
    ///
    /// `None` until the host has tagged a frame with an input this viewer sent.
    /// The number is send-to-frame-ready: it includes injection, the game's
    /// render up to the moment of capture, capture, encode, network and decode.
    /// A shell that presents the frame itself can call
    /// [`SessionHandle::report_frame_ready`] to close the measurement at the
    /// present instead.
    #[must_use]
    pub fn input_to_photon(&self) -> InputToPhotonSnapshot {
        let meter = self.shared.input_to_photon();
        InputToPhotonSnapshot {
            last: meter.last(),
            samples: meter.samples(),
            p50: meter.p50(),
            p95: meter.p95(),
        }
    }

    /// Closes the input-to-photon measurement for a frame the shell has shown.
    ///
    /// The reader already measures to frame-ready; a shell that knows when the
    /// picture actually reached the screen calls this with the same tag and
    /// gets the honest number. Returns `None` when the frame carried no tag or
    /// the send time is gone.
    pub fn report_frame_ready(
        &self,
        input_seq: Option<u32>,
        at: Instant,
    ) -> Option<InputToPhotonSample> {
        self.shared.note_frame_ready(input_seq, at)
    }

    pub fn report_display(&self, display: DisplayCapability) -> bool {
        if self.shared.is_closed() || display.max_hz == 0 {
            return false;
        }
        self.shared.enqueue(SetDisplay { display }.packet());
        true
    }

    /// Records a mode request and sends it, if the table moved.
    fn request_mode(&self, mode: SessionMode, source: ModeSource) -> bool {
        if self.shared.is_closed() || !self.shared.game_offered() {
            return false;
        }
        let now_ms = self.shared.session_ms();
        let Some(mode) = self.shared.mode().request(mode, source, now_ms) else {
            return false;
        };
        self.shared.enqueue(SetMode { mode, source }.packet());
        true
    }

    /// Attaches a pad the person is holding (Phase 3 plan 03).
    ///
    /// `pad` is this viewer's own index, 0-7; the host maps it to a player slot
    /// and answers with `PAD_ASSIGN`. The name is for the host's device list and
    /// is truncated to the wire limit. Returns `false` for an index at or above
    /// [`crate::gamepad::MAX_VIEWER_PADS`], for a pad that is already attached,
    /// and for a closed session.
    ///
    /// Snapshots follow through [`SessionHandle::update_pad`]; the engine sends
    /// one on every change and repeats it every 50 ms so a lost release heals.
    pub fn attach_pad(&self, pad: u8, kind: PadKind, name: &str) -> bool {
        if self.shared.is_closed() {
            return false;
        }
        let name = truncate_pad_name(name);
        if !self.shared.pads().attach(pad, kind, &name) {
            return false;
        }
        self.shared.mappers().insert(pad, PadMapper::new(kind));
        match (PadAttach { pad, kind, name }).packet() {
            Ok(packet) => self.shared.link().enqueue(packet),
            Err(error) => {
                // The name is cosmetic; a pad that cannot be announced is not
                // attached at all, so the shell is not told it worked.
                tracing::warn!(?error, pad, "pad name refused");
                self.shared.pads().detach(pad);
                return false;
            }
        }
        self.shared.pads_notify.notify_one();
        // Phase 3 plan 02 M4: the first pad is the `ControllerConnected`
        // source. A second pad changes nothing, so the mode does not flap when
        // a person picks up a second controller.
        if self.shared.pads().count() == 1 {
            self.request_mode(SessionMode::Game, ModeSource::ControllerConnected);
        }
        true
    }

    /// Applies one complete pad snapshot.
    ///
    /// Returns `false` when the pad is not attached, which is a shell bug: the
    /// snapshot is dropped rather than sent for a pad the host never heard of.
    pub fn update_pad(&self, state: GamepadState) -> bool {
        if self.shared.is_closed() {
            return false;
        }
        if !self.shared.pads().update(state) {
            return false;
        }
        self.shared.pads_notify.notify_one();
        true
    }

    /// Applies one raw controller report (Phase 3 plan 05 M1).
    ///
    /// The platform adapter normalises its own API to [`RawPad`] — sticks to
    /// `-1..=1` with Y up, triggers to `0..=1`, buttons into the protocol's bit
    /// layout — and this applies the shared rules: the radial deadzone, the
    /// trigger threshold, the Nintendo A/B swap and the gyro contribution. The
    /// snapshot then goes out like any other.
    ///
    /// Returns `false` when the pad is not attached.
    pub fn update_pad_raw(&self, raw: &RawPad) -> bool {
        if self.shared.is_closed() {
            return false;
        }
        let state = {
            let mappers = self.shared.mappers();
            let Some(mapper) = mappers.get(&raw.pad) else {
                return false;
            };
            mapper.map(raw)
        };
        self.update_pad(state)
    }

    /// Sets one pad's gyro aiming (Phase 3 plan 05 M5).
    ///
    /// Returns `false` when the pad is not attached.
    pub fn set_pad_gyro(&self, pad: u8, config: GyroConfig) -> bool {
        let mut mappers = self.shared.mappers();
        let Some(mapper) = mappers.get_mut(&pad) else {
            return false;
        };
        mapper.set_gyro(config);
        true
    }

    /// Records the rate a pad reads while it is held still, so the gyro does
    /// not drift. The shell calls this after a second of stillness on attach.
    ///
    /// Returns `false` when the pad is not attached.
    pub fn calibrate_pad_gyro(&self, pad: u8, sample: GyroSample) -> bool {
        let mut mappers = self.shared.mappers();
        let Some(mapper) = mappers.get_mut(&pad) else {
            return false;
        };
        mapper.calibrate(sample);
        true
    }

    /// Feeds one gyro sample for a pad.
    ///
    /// `modifier_held` is the ratchet's gate (LT or L1). The contribution is
    /// merged into the next [`SessionHandle::update_pad_raw`].
    ///
    /// Returns `false` when the pad is not attached.
    pub fn pad_gyro(&self, pad: u8, sample: GyroSample, modifier_held: bool) -> bool {
        let mut mappers = self.shared.mappers();
        let Some(mapper) = mappers.get_mut(&pad) else {
            return false;
        };
        mapper.gyro(sample, modifier_held);
        true
    }

    /// Takes a pad's gyro contribution as relative mouse motion, in pixels.
    ///
    /// Only meaningful with [`crate::GyroOutput::RelativeMouse`]; the shell
    /// sends it as pointer-locked motion.
    pub fn take_pad_gyro_mouse(&self, pad: u8) -> (i16, i16) {
        let mut mappers = self.shared.mappers();
        mappers
            .get_mut(&pad)
            .map_or((0, 0), PadMapper::take_gyro_mouse)
    }

    /// Detaches a pad, and stops its motors.
    ///
    /// Returns `false` when the pad was not attached.
    pub fn detach_pad(&self, pad: u8) -> bool {
        if self.shared.is_closed() {
            return false;
        }
        if !self.shared.pads().detach(pad) {
            return false;
        }
        self.shared.mappers().remove(&pad);
        self.shared.link().enqueue(PadDetach { pad }.packet());
        if let Some((pad, low, high)) = self.shared.stop_rumble(pad) {
            self.shared.sink().on_rumble(pad, low, high);
        }
        self.shared.pads_notify.notify_one();
        // The last pad going away is the source leaving. The mode does not
        // change here: the ten-second rule decides, so a controller that
        // reconnects after a battery change does not flap the session.
        if self.shared.pads().count() == 0 {
            self.request_mode(SessionMode::Desk, ModeSource::ControllerConnected);
        }
        true
    }

    /// Replace the host's clipboard.
    ///
    /// # Errors
    ///
    /// `InvalidRequest` when `text` is larger than the wire limit; the host
    /// would reject it, so the viewer refuses first and says why.
    pub fn send_clipboard(&self, text: &str) -> Result<(), ViewerError> {
        if text.len() > oyna_protocol::CLIPBOARD_LIMIT {
            return Err(ViewerError::InvalidRequest {
                detail: format!(
                    "clipboard is {} bytes; the host accepts at most {}",
                    text.len(),
                    oyna_protocol::CLIPBOARD_LIMIT
                ),
            });
        }
        if !self.shared.is_closed() {
            self.shared
                .enqueue(packet(TYPE_CLIPBOARD, 0, text.as_bytes()));
        }
        Ok(())
    }

    /// Whether the host takes pictures on its clipboard, not only text.
    pub fn clipboard_pictures_offered(&self) -> bool {
        self.shared
            .features()
            .and_then(|features| features.clipboard_pictures)
            .is_some_and(crate::HostFeatureVersion::is_usable)
    }

    /// Replace the host's clipboard with a picture, given as one PNG or JPEG
    /// file.
    ///
    /// # Errors
    ///
    /// `InvalidRequest` when the host takes only text, or the bytes are not a
    /// picture it would accept.
    pub fn send_clipboard_picture(&self, picture: &[u8]) -> Result<(), ViewerError> {
        if !self.clipboard_pictures_offered() {
            return Err(ViewerError::InvalidRequest {
                detail: "the host's clipboard takes only text".to_owned(),
            });
        }
        let Some(packet) = oyna_protocol::clipboard_picture_packet(picture, 0) else {
            return Err(ViewerError::InvalidRequest {
                detail: "not a PNG or JPEG the host accepts".to_owned(),
            });
        };
        if !self.shared.is_closed() {
            self.shared.enqueue(packet);
        }
        Ok(())
    }

    /// The value of the clipboard controls: `on`, and whether this shell takes
    /// pictures.
    fn clipboard_value(&self, on: bool) -> u32 {
        let pictures = if on && self.shared.sink().takes_clipboard_pictures() {
            oyna_protocol::CLIPBOARD_TAKES_PICTURES
        } else {
            0
        };
        u32::from(on) | pictures
    }

    /// Turn automatic clipboard sync on or off (paired devices only; the host
    /// ignores it otherwise). With it on, the host sends its text at once and
    /// after every copy through [`crate::SessionSink::on_clipboard_sync`]; the
    /// viewer sends its own copies with [`SessionHandle::send_clipboard`].
    pub fn set_clipboard_sync(&self, on: bool) {
        if !self.shared.is_closed() {
            self.shared.send_control(
                oyna_protocol::CONTROL_CLIPBOARD_SYNC,
                self.clipboard_value(on),
            );
        }
    }

    /// Look at the host's clipboard without being asked, for example when the
    /// person leaves the session's window. Unlike
    /// [`SessionHandle::request_clipboard`] it does not bring back a picture
    /// this viewer already has.
    pub fn refresh_clipboard(&self) {
        if !self.shared.is_closed() {
            let value = self.clipboard_value(true) | oyna_protocol::CLIPBOARD_ONLY_NEW_PICTURE;
            self.shared.send_control(CONTROL_CLIPBOARD_READ, value);
        }
    }

    /// Ask the host to send its clipboard.
    pub fn request_clipboard(&self) {
        if !self.shared.is_closed() {
            self.shared
                .send_control(CONTROL_CLIPBOARD_READ, self.clipboard_value(true));
        }
    }

    /// Turn host audio on or off, choosing Opus when this viewer decodes it and
    /// the host offered it.
    pub fn set_audio(&self, enabled: bool, opus: bool) {
        let pending = self.shared.audio().set(enabled, opus);
        if let Some(value) = pending {
            tracing::info!(value, "host audio control");
            self.shared.send_control(CONTROL_AUDIO, value);
        }
    }

    /// Ask the host for a new bitrate ceiling in kbps.
    pub fn set_bitrate(&self, bitrate_kbps: u32) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_SET_BITRATE, bitrate_kbps);
        }
    }

    /// An ephemeral normalized mark on stream zero. Never synthesize input.
    pub fn draw_mark(&self, kind: u8, point: u32) {
        if matches!(kind, 33..=35) && !self.shared.is_closed() {
            self.shared.send_control(kind, point);
        }
    }

    /// Ask the host to switch display.
    pub fn select_display(&self, display_id: u32) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_SELECT_DISPLAY, display_id);
        }
    }

    /// Ask for an IDR without changing anything else. A presenter calls this
    /// after a decoder reset.
    pub fn request_keyframe(&self) {
        if !self.shared.is_closed() {
            self.shared.request_keyframe();
        }
    }

    /// Sends a multi-touch contact event to the host (Phase 2 D5).
    pub fn send_touch(&self, event: &oyna_protocol::TouchEvent) {
        if !self.shared.is_closed() {
            self.shared
                .link()
                .enqueue(oyna_protocol::touch_packet(event));
        }
    }

    /// Sends a pen digitizer event to the host (Phase 2 D5).
    pub fn send_pen(&self, event: &oyna_protocol::PenEvent) {
        if !self.shared.is_closed() {
            self.shared.link().enqueue(oyna_protocol::pen_packet(event));
        }
    }

    /// Toggles or sets session pause state on the host (Phase 2 D5).
    pub fn set_paused(&self, paused: bool) {
        if !self.shared.is_closed() {
            self.shared.paused.store(paused, Ordering::Release);
            self.shared
                .send_control(oyna_protocol::CONTROL_PAUSE, u32::from(paused));
        }
    }

    /// Whether the session is currently paused on the host (Phase 2 D5).
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// The host's file-transfer limits, or `None` when this viewer may not send
    /// files (the host advertises `files` only for a device it trusts with
    /// them).
    ///
    /// A WinUI drop target reads this to show a copy cursor only when it can
    /// work, and "This Mac can't receive files" otherwise (plan 06 M5).
    #[must_use]
    pub fn files_capability(&self) -> Option<HostFiles> {
        self.shared
            .features()
            .and_then(|features| features.files)
            .filter(HostFiles::is_usable)
    }

    /// Send one or more files to the host.
    ///
    /// Every path is validated before anything is offered: a missing file, a
    /// directory, a symbolic link, a name the host cannot use, or an offer over
    /// the host's limits is refused here with a typed
    /// [`ViewerError::FileTransfer`], and no byte of the transfer reaches the
    /// wire. The transfer then runs on the session, and `listener` hears its
    /// progress and its outcome. [`FileTransfer::cancel`] stops it and the host
    /// deletes its partial file.
    ///
    /// A network drop ends the transfer (plan 06 has no resume); the shell may
    /// offer "Send again" once the session is back.
    ///
    /// Must be called from a tokio runtime context (the same runtime the
    /// session runs on), like the rest of this handle.
    ///
    /// # Errors
    ///
    /// [`ViewerError::FileTransfer`] when the host does not take files from
    /// this device, when a transfer is already running, when a path is unsafe
    /// or unreadable, or when the offer is over the host's limits.
    pub fn send_files<P>(
        &self,
        paths: impl IntoIterator<Item = P>,
        listener: Arc<dyn FileTransferListener>,
    ) -> Result<FileTransfer, ViewerError>
    where
        P: AsRef<Path>,
    {
        self.send_files_with(paths, listener, FileSendOptions::default())
    }

    /// [`SessionHandle::send_files`] with explicit options.
    ///
    /// # Errors
    ///
    /// The same as [`SessionHandle::send_files`].
    pub fn send_files_with<P>(
        &self,
        paths: impl IntoIterator<Item = P>,
        listener: Arc<dyn FileTransferListener>,
        options: FileSendOptions,
    ) -> Result<FileTransfer, ViewerError>
    where
        P: AsRef<Path>,
    {
        crate::files::begin(&self.shared, paths, listener, options)
    }

    /// Ask the host to resend its capabilities document.
    pub fn request_capabilities(&self) {
        if !self.shared.is_closed() {
            self.shared.send_control(CONTROL_REQUEST_CAPABILITIES, 0);
        }
    }

    /// Stop the session. `on_closed(CloseReason::Closed)` follows, and no
    /// resume is attempted.
    pub fn close(&self) {
        self.shared.close();
    }

    /// Whether the session has stopped. A session that is reconnecting is not
    /// closed: the handle stays usable and the resumer owns the wait.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.shared.is_closed()
    }

    /// Whether this session is currently in a pre-connected (standby) state (Phase 2 D8).
    #[must_use]
    pub fn is_preconnected(&self) -> bool {
        self.shared.preconnected.load(Ordering::SeqCst)
    }

    /// Activates a pre-connected session by unpausing host output and requesting
    /// the warm keyframe (Phase 2 D8).
    pub fn activate(&self) {
        if self.shared.preconnected.swap(false, Ordering::SeqCst) {
            tracing::info!("activating pre-connected session (Phase 2 D8)");
            self.shared.send_control(oyna_protocol::CONTROL_ACTIVATE, 0);
        }
    }

    /// Takes the fast resumption token received from the host, if any (Phase 2 D8 / SC2).
    #[must_use]
    pub fn take_resume_token(&self) -> Option<[u8; oyna_protocol::RESUME_TOKEN_LEN]> {
        self.shared.take_resume_token()
    }

    /// Manually triggers fallback from UDP video to TLS TCP video (Phase 2 D7).
    pub fn trigger_tcp_fallback(&self) {
        self.shared.trigger_tcp_fallback();
    }
}

/// Starts a session's first link and its resumer.
pub(crate) fn start(
    runtime: crate::connect::ViewerRuntime,
    request: crate::connect::ConnectRequest,
    opened: OpenedSession,
    sink: Arc<dyn SessionSink>,
) -> SessionHandle {
    let (stop, _) = watch::channel(false);
    let (drops, drop_rx) = mpsc::channel::<CloseReason>(4);
    let shared = Arc::new(SessionShared {
        // A placeholder until `attach` installs the real link; nothing can
        // observe it before `attach` returns.
        link: RwLock::new(Arc::new(SessionLink::placeholder(opened.info))),
        clock: ClientClock::new(),
        metrics: Mutex::new(StreamMetrics::default()),
        audio: Mutex::new(AudioNegotiation::default()),
        features: Mutex::new(None),
        file_link: FileLink::default(),
        transfers: AtomicU32::new(1),
        sink,
        finished: AtomicBool::new(false),
        stop,
        drops,
        resume_token: Mutex::new(None),
        preconnected: AtomicBool::new(request.preconnect),
        paused: AtomicBool::new(false),
        pads: Mutex::new(PadScheduler::new()),
        rumble: Mutex::new(RumbleIn::new()),
        mappers: Mutex::new(std::collections::BTreeMap::new()),
        pads_notify: Notify::new(),
        mode: Mutex::new(ModeState::new()),
        pointer_sensitivity: AtomicU32::new(1.0f32.to_bits()),
        input_sent: Mutex::new(std::collections::VecDeque::with_capacity(
            INPUT_SENT_HISTORY,
        )),
        input_to_photon: Mutex::new(InputToPhoton::new()),
    });

    attach(&shared, opened, false);
    crate::resume::spawn(Arc::clone(&shared), runtime, request, drop_rx);
    SessionHandle { shared }
}

/// Installs one connection and starts its tasks.
///
/// `resumed` is true for every link after the first: the shell keeps its last
/// frame across the gap, so the host is asked for an IDR at once and the first
/// frame after a resume is a keyframe a decoder can start on.
pub(crate) fn attach(shared: &Arc<SessionShared>, opened: OpenedSession, resumed: bool) {
    let OpenedSession {
        standby,
        info,
        read_half,
        write_half,
        udp,
        device,
        host_key,
        wifi_guard,
    } = opened;
    let (tx, rx) = mpsc::channel(WRITE_QUEUE);
    let (file_tx, file_rx) = mpsc::channel(crate::files::FILE_QUEUE);
    let (close, close_rx) = watch::channel(false);
    // Plan 10: an input queue only exists when the host's acknowledgement
    // offered a sealed OYN2 uplink; without one every event stays on OYN1 4/5.
    let input_capable = udp
        .as_ref()
        .is_some_and(|session| session.uplink_target.is_some());
    let (input_tx, input_rx) = mpsc::channel(INPUT_QUEUE);
    let input_counters = Arc::new(InputCounters::default());
    input_counters
        .udp_capable
        .store(input_capable, Ordering::Relaxed);
    let link = Arc::new(SessionLink {
        tx,
        file_tx,
        close,
        info,
        device,
        host_key,
        failure: Mutex::new(None),
        last_rx: Mutex::new(Instant::now()),
        reported: AtomicBool::new(false),
        input_tx: input_capable.then_some(input_tx),
        input_counters: Arc::clone(&input_counters),
        relative_totals: Mutex::new(RelativeTotals::default()),
        tcp_fallback: AtomicBool::new(false),
        cursor_captured: AtomicBool::new(false),
        _wifi_guard: wifi_guard,
    });
    // An explicitly paused session may resume after the shell activated it.
    // A foreground standby handoff already wrote ACTIVATE before attach.
    if standby && !shared.preconnected.load(Ordering::SeqCst) {
        link.send_control(oyna_protocol::CONTROL_ACTIVATE, 0);
    }
    // A new link's totals start at zero, so the session's sensitivity has to be
    // applied to them here (Phase 3 plan 07 M1).
    link.set_relative_sensitivity(shared.pointer_sensitivity());
    shared.install(Arc::clone(&link));

    {
        let mut metrics = shared.metrics();
        metrics.tls_resumed = info.tls_resumed;
        metrics.connect_duration_ms = info.connect_duration_ms;
    }

    // The shell learns the geometry of every connection before its frames.
    shared.sink().on_info(&info);

    tokio::spawn(writer_task(
        Arc::clone(&link),
        rx,
        file_rx,
        write_half,
        close_rx.clone(),
    ));
    tokio::spawn(clock_task(
        Arc::clone(shared),
        Arc::clone(&link),
        close_rx.clone(),
    ));
    tokio::spawn(stall_task(Arc::clone(&link)));
    tokio::spawn(pads_task(
        Arc::clone(shared),
        Arc::clone(&link),
        close_rx.clone(),
    ));
    tokio::spawn(mode_task(
        Arc::clone(shared),
        Arc::clone(&link),
        close_rx.clone(),
    ));
    tokio::spawn(reader_task(
        Arc::clone(shared),
        Arc::clone(&link),
        close_rx.clone(),
        read_half,
    ));
    if let Some(udp) = udp {
        let input = input_capable.then_some(InputChannel { commands: input_rx });
        tokio::spawn(udp_task(
            Arc::clone(shared),
            Arc::clone(&link),
            close_rx,
            udp,
            input,
        ));
    }

    // The Mac host sends capabilities only on request while the Windows host
    // also sends them unprompted; asking once makes both behave the same and is
    // what the Tauri client does after every connect.
    link.send_control(CONTROL_REQUEST_CAPABILITIES, 0);
    if resumed {
        link.request_keyframe();
    }
}

/// Records a link's end and either hands it to the resumer or finishes the
/// session.
///
/// Only the first task to notice a given link reports it, so a dead socket and
/// a silent one cannot both schedule a resume.
fn end_link(shared: &Arc<SessionShared>, link: &Arc<SessionLink>, reason: CloseReason) {
    if link.reported.swap(true, Ordering::SeqCst) {
        return;
    }
    let reason = match reason {
        CloseReason::Closed => link.take_failure().unwrap_or(CloseReason::Closed),
        other => other,
    };
    link.close();
    if shared.is_closed() {
        // The shell closed the handle; `on_closed` already went out.
        return;
    }
    match reason {
        CloseReason::Closed => {}
        // A host that breaks the protocol is not a network blip.
        CloseReason::Protocol(_) => shared.finish(&reason),
        resumable => {
            if shared.drops.try_send(resumable.clone()).is_err() {
                tracing::debug!("no resumer is listening; ending the session");
                shared.finish(&resumable);
            }
        }
    }
}

async fn writer_task(
    link: Arc<SessionLink>,
    mut rx: mpsc::Receiver<Vec<u8>>,
    mut files: mpsc::Receiver<Vec<u8>>,
    mut write_half: BoxedWriteHalf,
    mut close: watch::Receiver<bool>,
) {
    loop {
        if *close.borrow() || link.is_closed() {
            break;
        }
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    break;
                }
            }
            next = crate::files::next_outgoing(&mut rx, &mut files) => {
                let Some(Outgoing::Control(frame) | Outgoing::File(frame)) = next else { break };
                if write_half.write_all(&frame).await.is_err() {
                    // The reader sees the same broken socket and reports it.
                    break;
                }
            }
        }
    }
}

async fn clock_task(
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    mut close: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval(PING_INTERVAL);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        if *close.borrow() {
            break;
        }
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    break;
                }
            }
            _ = tick.tick() => {
                let ping = ping_packet(shared.clock.now_us());
                if let Err(error) = link.tx.try_send(ping) {
                    tracing::debug!(?error, "ping dropped");
                }
            }
        }
    }
}

/// Sends this link's pad snapshots and ends rumble whose ttl has passed.
///
/// One task per link, because a resume is a new host session: the first thing
/// it does is repeat `PAD_ATTACH` for every pad the viewer still holds, so the
/// host rebuilds the same player slots, and it forces one snapshot per pad so
/// the host's state is right immediately.
///
/// While a pad is attached (or a motor is running) it ticks at [`PAD_TICK`],
/// which is the plan's coalescing window for a 1 kHz controller. With nothing
/// attached it sleeps on [`SessionShared::pads_notify`] instead, so an idle
/// session costs no wake-ups.
async fn pads_task(
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    mut close: watch::Receiver<bool>,
) {
    for (pad, kind, name) in shared.pads().attached() {
        match (PadAttach { pad, kind, name }).packet() {
            Ok(packet) => link.enqueue(packet),
            Err(error) => tracing::warn!(?error, pad, "could not re-attach a pad"),
        }
    }
    shared.pads().reset_sent();

    let mut tick = tokio::time::interval(PAD_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        if *close.borrow() {
            return;
        }
        let active = shared.pads_active();
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    return;
                }
            }
            () = shared.pads_notify.notified(), if !active => {}
            _ = tick.tick(), if active => {}
            () = tokio::time::sleep(PAD_IDLE), if !active => {}
        }
        let now = Instant::now();
        // Bound before sending so the pad lock is not held across the queue.
        let due = shared.pads().due(now);
        for state in due {
            send_pad(&link, state);
        }
        for (pad, low, high) in shared.expire_rumble(now) {
            shared.sink().on_rumble(pad, low, high);
        }
    }
}

/// Drives the viewer's half of the Desk/Game rule table (Phase 3 plan 02 M4).
///
/// One task per link. It re-announces this viewer's sources first, because a
/// resume is a new host session with a fresh table, and then checks the
/// ten-second rule once a second: leaving game mode is the only thing that
/// needs a clock, and entering it is immediate.
///
/// The host runs the same table and confirms with the same command, so this
/// task only ever sends what the viewer itself decided; the shell's settings
/// move on the confirmation, not here.
async fn mode_task(
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    mut close: watch::Receiver<bool>,
) {
    if let Some(command) = shared.mode().resync() {
        link.enqueue(command.packet());
    }
    let mut tick = tokio::time::interval(MODE_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    return;
                }
            }
            _ = tick.tick() => {}
        }
        let now_ms = shared.session_ms();
        let left = shared.mode().tick(now_ms);
        if let Some(mode) = left {
            tracing::info!(?mode, "session mode after both sources left");
            link.enqueue(
                SetMode {
                    mode,
                    source: ModeSource::Auto,
                }
                .packet(),
            );
        }
    }
}

/// Sends one pad snapshot on the best path this link has.
///
/// A snapshot is a full state, so sending it on both paths would be harmless;
/// the sequenced one is preferred because it is the low-latency path and the
/// legacy frame loses the Guide, Share and paddle bits.
fn send_pad(link: &SessionLink, state: GamepadState) {
    if link.udp_input_ready() && link.try_send_input(InputRequest::Gamepad(state)) {
        return;
    }
    if let Some(packet) = InputRequest::Gamepad(state).legacy_packet() {
        link.enqueue(packet);
    }
}

/// Ends the link after [`STALL_TIMEOUT`] without a single packet.
///
/// A network blip often leaves the socket open (a Wi-Fi hop, a NAT rebinding),
/// so a dead peer does not always produce an I/O error. Silence is the signal.
/// Video at any sane frame rate and the 250 ms ping keep a live session well
/// inside the window; a paused host still answers pings.
async fn stall_task(link: Arc<SessionLink>) {
    let mut close = link.watch_close();
    let mut tick = tokio::time::interval(STALL_TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    return;
                }
            }
            _ = tick.tick() => {
                if link.silent_for() >= STALL_TIMEOUT {
                    tracing::info!(
                        silent_ms = link.silent_for().as_millis(),
                        "no packet for the stall window; reconnecting"
                    );
                    link.fail(CloseReason::Stalled);
                    return;
                }
            }
        }
    }
}

async fn reader_task(
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    close: watch::Receiver<bool>,
    read_half: BoxedReadHalf,
) {
    let reason =
        crate::tcp_reader::run(read_half, Arc::clone(&link), Arc::clone(&shared), close).await;
    // Which task ended the link, and why, decides whether the viewer reconnects
    // into a healthy session or keeps landing in a half-dead one.
    tracing::info!(%reason, "control reader ended");
    end_link(&shared, &link, reason);
}

async fn udp_task(
    shared: Arc<SessionShared>,
    link: Arc<SessionLink>,
    close: watch::Receiver<bool>,
    udp: UdpSession,
    input: Option<InputChannel>,
) {
    let reason =
        crate::udp_reader::run(udp, Arc::clone(&shared), Arc::clone(&link), close, input).await;
    tracing::info!(%reason, "OYN2 receiver stopped");
    if !matches!(reason, CloseReason::Closed) {
        end_link(&shared, &link, reason);
    }
}

/// Audio fragments delivered to the sink from one batch of released frames.
pub(crate) fn emit_audio(sink: &dyn SessionSink, audio: &mut UdpAudio, now: std::time::Instant) {
    let sample_rate = audio.sample_rate();
    let channels = audio.channels();
    for released in audio.release(now) {
        sink.on_audio(crate::sink::AudioPacket {
            pts_us: released.frame.pts_us,
            sample_rate,
            channels,
            encoding: oyna_protocol::AudioEncoding::Opus,
            samples_per_frame: 0,
            data: &released.frame.data,
            lost_before: released.lost_before,
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const GAME: SessionMode = SessionMode::Game;
    const DESK: SessionMode = SessionMode::Desk;

    #[test]
    fn a_request_does_not_move_the_confirmed_mode() {
        let mut state = ModeState::new();
        assert_eq!(state.mode(), DESK);
        // The viewer asks for game mode; the shell's settings must not move
        // until the host agrees.
        assert_eq!(
            state.request(GAME, ModeSource::ControllerConnected, 0),
            Some(GAME)
        );
        assert_eq!(state.mode(), DESK, "not confirmed yet");
        // The host confirms with the same command.
        assert_eq!(
            state.confirm(GAME, ModeSource::ControllerConnected, 5),
            Some(GAME)
        );
        assert_eq!(state.mode(), GAME);
        // A repeat confirmation changes nothing.
        assert_eq!(
            state.confirm(GAME, ModeSource::ControllerConnected, 10),
            None
        );
    }

    #[test]
    fn a_repeated_request_is_not_sent_twice() {
        let mut state = ModeState::new();
        assert_eq!(
            state.request(GAME, ModeSource::ControllerConnected, 0),
            Some(GAME)
        );
        assert_eq!(
            state.request(GAME, ModeSource::ControllerConnected, 10),
            None,
            "the table did not move"
        );
    }

    #[test]
    fn a_pin_survives_an_automatic_source_and_clears_on_auto() {
        let mut state = ModeState::new();
        state.request(GAME, ModeSource::ControllerConnected, 0);
        state.confirm(GAME, ModeSource::ControllerConnected, 0);
        // A person pins desk mode while the pad is still attached.
        assert_eq!(state.request(DESK, ModeSource::Manual, 100), Some(DESK));
        assert!(state.pinned());
        // The pad is still there, so the automatic source keeps saying game
        // mode; the pin is what makes it a no-op.
        assert_eq!(
            state.request(GAME, ModeSource::ControllerConnected, 200),
            None
        );
        assert_eq!(state.mode(), GAME, "the host has not confirmed the pin yet");
        // "Auto" hands the mode back: the pad is still there, so game mode.
        assert_eq!(state.clear_pin(300), Some(GAME));
        assert!(!state.pinned());
        // Clearing an already-clear pin sends nothing.
        assert_eq!(state.clear_pin(400), None);
    }

    #[test]
    fn the_ten_second_rule_fires_once_and_asks_for_auto() {
        let mut state = ModeState::new();
        state.request(GAME, ModeSource::ControllerConnected, 0);
        state.confirm(GAME, ModeSource::ControllerConnected, 0);
        state.request(DESK, ModeSource::ControllerConnected, 1_000);
        assert_eq!(state.tick(10_999), None, "one millisecond short");
        assert_eq!(state.tick(11_000), Some(DESK));
        assert_eq!(state.tick(12_000), None, "already desk");
        assert_eq!(state.mode(), GAME, "the host has not confirmed yet");
    }

    #[test]
    fn a_new_link_re_announces_what_the_viewer_knows() {
        // Nothing to say on a fresh session.
        assert_eq!(ModeState::new().resync(), None);

        // A pad is attached: the host's new table has to hear about it.
        let mut state = ModeState::new();
        state.request(GAME, ModeSource::ControllerConnected, 0);
        assert_eq!(
            state.resync(),
            Some(SetMode {
                mode: GAME,
                source: ModeSource::ControllerConnected
            })
        );

        // A pin outranks the source, because the host has to know not to
        // follow its own automatic sources.
        state.request(DESK, ModeSource::Manual, 100);
        assert_eq!(
            state.resync(),
            Some(SetMode {
                mode: DESK,
                source: ModeSource::Manual
            })
        );
    }
}
