//! Threaded OPV2 UDP sender.
//!
//! The encoder callback must never block on fragmentation, Reed-Solomon parity,
//! pacing, or a UDP write. A bounded command queue decouples it from the sender
//! thread; when the queue is full the oldest video frame is evicted so the
//! viewer stays at the live edge instead of replaying a stale backlog. Dropping
//! a frame creates an id gap, which makes the receiver request a keyframe.
//!
//! NACKs and receiver reports enter through the same command queue. For paired
//! sessions a second thread also reads the connected UDP socket, so a client
//! can send sealed NACK datagrams (see [`crate::uplink`]) instead of queuing
//! them behind the TCP control stream. The sender
//! thread owns the fragmenter, retransmit cache, and pacer, so no transport
//! state is shared across threads except the atomics used for statistics and the
//! ABR controller.

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::fmt;
use std::net::{SocketAddr, UdpSocket};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::abr::{AbrConfig, AbrController, AbrDecision, AbrError, ReceiverReport};
use crate::audio::{AUDIO_NACK_GROUP, AudioFormat, AudioSendState};
use crate::crypto::{AUTH_OVERHEAD, CryptoError, MediaCipher};
use crate::fec::{FecConfig, FecError};
use crate::fragment::{FragmentError, Fragmenter, FrameRef};
use crate::nack::NackRequest;
use crate::pacer::{Pacer, PacerConfig, PacerError};
use crate::packet::{PacketHeader, PacketType, frame_checksum};
use crate::retransmit::{RetransmitCache, RetransmitError};
use crate::uplink::UplinkOpener;

const DEFAULT_MAX_DATAGRAM_SIZE: usize = crate::packet::MAX_DATAGRAM_SIZE;
const DEFAULT_BURST_BYTES: u32 = 9_600;
const DEFAULT_CACHE_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CACHE_FRAMES: usize = 120;
const PACING_MULTIPLIER: f64 = 2.75;
const ABR_INCREASE_INTERVAL: Duration = Duration::from_millis(250);
const ABR_MAX_PARITY: u8 = 4;
const HEARTBEAT_PAYLOAD_SIZE: usize = 8;
/// Parity leaves this long after its frame's data. Wi-Fi loses datagrams in
/// bursts (a failed aggregate takes several consecutive packets), so parity
/// sent back-to-back with the data it protects tends to die with it. A few
/// milliseconds of separation decorrelates the two at no cost to the
/// loss-free path, where the data alone completes the frame.
const PARITY_SPREAD: Duration = Duration::from_millis(6);
/// Keyframes are the costliest frames to lose (the receiver must wait for
/// another IDR), so they get at least this many parity shards per group.
const KEYFRAME_MIN_PARITY: u8 = 4;
/// DSCP AF41 (`0x22 << 2`), the WebRTC marking for interactive video. WMM maps
/// it to the AC_VI queue, which gets shorter contention windows and longer
/// transmit opportunities at the access point than best effort, so a backlog
/// built up while the client radio was briefly away drains sooner.
const VIDEO_TOS: u32 = 0x88;
const MIN_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(50);
/// Audio datagrams kept for NACK repair: 1.28 s of 20 ms frames covers a
/// Bluetooth coexistence outage plus several repair round trips.
const AUDIO_CACHE_FRAMES: usize = 64;
/// How often the uplink thread wakes without traffic to notice shutdown.
const UPLINK_READ_TIMEOUT: Duration = Duration::from_millis(50);
/// Back-off after an unexpected socket error so a persistent error (for
/// example repeated ICMP port-unreachable reports) cannot spin a core.
const UPLINK_ERROR_BACKOFF: Duration = Duration::from_millis(5);

/// Sender setup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SenderConfig {
    /// Unique media session id. The receiver rejects other ids.
    pub session_id: u32,
    /// Client UDP address, normally the source IP and advertised UDP port.
    pub peer: SocketAddr,
    /// Initial and maximum encoder bitrate in bits per second.
    pub target_bitrate_bps: u32,
    /// Data shards per FEC group.
    pub data_shards: u8,
    /// Initial parity shards per FEC group.
    pub parity_shards: u8,
    /// Maximum queued encoded frames before new frames are dropped.
    pub queue_frames: usize,
    /// Maximum UDP datagram size, including the 44-byte OPV2 header.
    pub max_datagram_size: usize,
    /// Idle heartbeat cadence. The sender emits an OPV2 ping even when the
    /// encoder is producing no frames, so a client can distinguish a static
    /// screen from a dead UDP path.
    pub heartbeat_interval: Duration,
}

impl SenderConfig {
    /// Returns the production default datagram budget.
    #[must_use]
    pub const fn default_max_datagram_size() -> usize {
        DEFAULT_MAX_DATAGRAM_SIZE
    }

    /// Returns the production idle heartbeat cadence.
    #[must_use]
    pub const fn default_heartbeat_interval() -> Duration {
        Duration::from_secs(1)
    }
}

/// Cumulative sender counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SenderStatsSnapshot {
    /// Encoded frames fully handed to UDP.
    pub frames_sent: u64,
    /// Media and parity datagrams sent.
    pub packets_sent: u64,
    /// Payload plus header bytes sent.
    pub bytes_sent: u64,
    /// Frames dropped because the encoder queue was full or framing failed.
    pub dropped_frames: u64,
    /// Datagrams dropped because the queue was full.
    pub dropped_packets: u64,
    /// Retransmitted datagrams sent in response to a NACK.
    pub retransmits: u64,
    /// Idle OPV2 ping datagrams sent.
    pub heartbeats_sent: u64,
    /// Audio datagrams sent, excluding repairs.
    pub audio_sent: u64,
    /// Audio datagrams resent in response to an audio NACK.
    pub audio_retransmits: u64,
    /// UDP send errors.
    pub send_errors: u64,
    /// Whether the OS accepted the AF41 (WMM video) DSCP marking.
    pub dscp_marked: bool,
    /// Authenticated NACK datagrams accepted from the client.
    pub uplink_nacks: u64,
    /// Datagrams on the sender socket that were rejected (unauthenticated,
    /// replayed, malformed, or over the rate limit). The client's one-byte
    /// UDP punch lands here too.
    pub uplink_rejected: u64,
}

#[derive(Debug, Default)]
struct SenderStats {
    frames_sent: AtomicU64,
    packets_sent: AtomicU64,
    bytes_sent: AtomicU64,
    dropped_frames: AtomicU64,
    dropped_packets: AtomicU64,
    retransmits: AtomicU64,
    heartbeats_sent: AtomicU64,
    audio_sent: AtomicU64,
    audio_retransmits: AtomicU64,
    send_errors: AtomicU64,
    dscp_marked: AtomicBool,
    uplink_nacks: AtomicU64,
    uplink_rejected: AtomicU64,
}

impl SenderStats {
    fn snapshot(&self) -> SenderStatsSnapshot {
        SenderStatsSnapshot {
            frames_sent: self.frames_sent.load(Ordering::Relaxed),
            packets_sent: self.packets_sent.load(Ordering::Relaxed),
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            dropped_packets: self.dropped_packets.load(Ordering::Relaxed),
            retransmits: self.retransmits.load(Ordering::Relaxed),
            heartbeats_sent: self.heartbeats_sent.load(Ordering::Relaxed),
            audio_sent: self.audio_sent.load(Ordering::Relaxed),
            audio_retransmits: self.audio_retransmits.load(Ordering::Relaxed),
            send_errors: self.send_errors.load(Ordering::Relaxed),
            dscp_marked: self.dscp_marked.load(Ordering::Relaxed),
            uplink_nacks: self.uplink_nacks.load(Ordering::Relaxed),
            uplink_rejected: self.uplink_rejected.load(Ordering::Relaxed),
        }
    }
}

/// Bounded command queue that prefers the newest video frame.
///
/// A slow network or encoder must not make the viewer replay a backlog of
/// stale frames. Controls stay ordered and are retained when possible; when
/// the queue fills, the oldest video frame is evicted. Dropping a frame leaves
/// a frame-id gap, which makes the receiver request a fresh keyframe.
#[derive(Debug)]
struct CommandQueue {
    state: Mutex<QueueState>,
    wake: Condvar,
    capacity: usize,
}

#[derive(Debug, Default)]
struct QueueState {
    commands: VecDeque<Command>,
    closed: bool,
}

#[derive(Debug)]
enum PopTimeout {
    Command(Command),
    Timeout,
    Closed,
}

impl CommandQueue {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(QueueState::default()),
            wake: Condvar::new(),
            capacity: capacity.max(1),
        }
    }

    fn push_frame(&self, command: Command, stats: &SenderStats) -> Result<(), SenderError> {
        let mut queue = self.state.lock().map_err(|_| SenderError::Closed)?;
        if queue.closed {
            return Err(SenderError::Closed);
        }
        if queue.commands.len() >= self.capacity {
            if let Some(position) = queue
                .commands
                .iter()
                .position(|item| matches!(item, Command::Frame { .. }))
            {
                queue.commands.remove(position);
                stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
            } else {
                queue.commands.pop_front();
                stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
            }
        }
        queue.commands.push_back(command);
        self.wake.notify_one();
        Ok(())
    }

    fn push_control(&self, command: Command, stats: &SenderStats) -> Result<(), SenderError> {
        let mut queue = self.state.lock().map_err(|_| SenderError::Closed)?;
        if queue.closed {
            return Err(SenderError::Closed);
        }
        if queue.commands.len() >= self.capacity {
            if let Some(position) = queue
                .commands
                .iter()
                .position(|item| matches!(item, Command::Frame { .. }))
            {
                queue.commands.remove(position);
                stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
            } else {
                queue.commands.pop_front();
                stats.dropped_packets.fetch_add(1, Ordering::Relaxed);
            }
        }
        queue.commands.push_back(command);
        self.wake.notify_one();
        Ok(())
    }

    /// Waits up to `timeout` for a command so the sender thread can also run
    /// its idle heartbeat timer.
    fn pop_timeout(&self, timeout: Duration) -> PopTimeout {
        let Ok(mut state) = self.state.lock() else {
            return PopTimeout::Closed;
        };
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(command) = state.commands.pop_front() {
                return PopTimeout::Command(command);
            }
            if state.closed {
                return PopTimeout::Closed;
            }
            let now = Instant::now();
            if now >= deadline {
                return PopTimeout::Timeout;
            }
            let remaining = deadline.saturating_duration_since(now);
            state = match self.wake.wait_timeout(state, remaining) {
                Ok((state, _)) => state,
                Err(_) => return PopTimeout::Closed,
            };
        }
    }

    fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            self.wake.notify_all();
        }
    }
}

/// A sender runtime that owns a bounded queue and a background UDP thread.
#[derive(Debug)]
pub struct ThreadedSender {
    queue: Option<Arc<CommandQueue>>,
    join: Option<JoinHandle<()>>,
    uplink: Option<UplinkThread>,
    stats: Arc<SenderStats>,
    abr: Arc<Mutex<AbrController>>,
    next_frame_id: AtomicU32,
    data_shards: u8,
    local_port: u16,
}

impl ThreadedSender {
    /// Creates and starts a sender.
    ///
    /// # Errors
    ///
    /// Returns an error for a zero bitrate, an invalid FEC shape, a socket
    /// failure, or an invalid pacing configuration.
    pub fn new(config: SenderConfig) -> Result<Self, SenderError> {
        Self::new_inner(config, None)
    }

    /// Creates a sender whose OPV2 media datagrams are authenticated and
    /// encrypted with a key derived from the pairing token.
    ///
    /// The sender also accepts sealed NACK datagrams from the client on its
    /// UDP socket; hosts advertise this with [`crate::uplink::UPLINK_NACK`].
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::Crypto`] when the key cannot be initialized.
    pub fn new_authenticated(config: SenderConfig, token: &[u8; 32]) -> Result<Self, SenderError> {
        Self::new_inner(config, Some((*token, None)))
    }

    /// Like [`Self::new_authenticated`], but the media and uplink keys also depend on
    /// a per-session nonce the host sends the viewer in the hello ack.
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::Crypto`] when the key cannot be initialized.
    pub fn new_authenticated_session(
        config: SenderConfig,
        token: &[u8; 32],
        nonce: &[u8; crate::crypto::SESSION_NONCE_LEN],
    ) -> Result<Self, SenderError> {
        Self::new_inner(config, Some((*token, Some(*nonce))))
    }

    fn new_inner(
        config: SenderConfig,
        keys: Option<([u8; 32], Option<[u8; crate::crypto::SESSION_NONCE_LEN]>)>,
    ) -> Result<Self, SenderError> {
        if config.target_bitrate_bps == 0 {
            return Err(SenderError::InvalidConfig("bitrate is zero"));
        }
        if config.queue_frames == 0 {
            return Err(SenderError::InvalidConfig("queue_frames is zero"));
        }
        if config.data_shards == 0 || config.parity_shards == 0 {
            return Err(SenderError::InvalidConfig("FEC shard count is zero"));
        }
        if config.max_datagram_size <= crate::packet::HEADER_SIZE {
            return Err(SenderError::InvalidConfig("datagram size is too small"));
        }
        if config.heartbeat_interval < MIN_HEARTBEAT_INTERVAL {
            return Err(SenderError::InvalidConfig(
                "heartbeat interval is too short",
            ));
        }

        let cipher = keys
            .as_ref()
            .map(|(token, nonce)| match nonce {
                Some(nonce) => MediaCipher::from_session(token, nonce),
                None => MediaCipher::from_token(token),
            })
            .transpose()?;
        let opener = keys
            .as_ref()
            .map(|(token, nonce)| match nonce {
                Some(nonce) => UplinkOpener::from_session(config.session_id, token, nonce),
                None => UplinkOpener::from_token(config.session_id, token),
            })
            .transpose()?;
        let datagram_limit = if cipher.is_some() {
            config.max_datagram_size.saturating_sub(AUTH_OVERHEAD)
        } else {
            config.max_datagram_size
        };
        if datagram_limit <= crate::packet::HEADER_SIZE {
            return Err(SenderError::InvalidConfig(
                "datagram size is too small for authenticated media",
            ));
        }

        let socket = UdpSocket::bind(("0.0.0.0", 0))?;
        let dscp_marked = socket2::SockRef::from(&socket)
            .set_tos_v4(VIDEO_TOS)
            .is_ok();
        let local_port = socket.local_addr()?.port();
        socket.connect(config.peer)?;
        let mut fragmenter = Fragmenter::new(
            config.session_id,
            datagram_limit,
            FecConfig::new(config.data_shards, config.parity_shards)?,
        )?;
        let mut cache = RetransmitCache::new(DEFAULT_CACHE_BYTES, DEFAULT_CACHE_FRAMES)?;
        let mut pacer = Pacer::new(PacerConfig::new(
            config.target_bitrate_bps,
            PACING_MULTIPLIER,
            DEFAULT_BURST_BYTES,
        )?)?;

        let minimum = (config.target_bitrate_bps / 8)
            .max(1_000_000)
            .min(config.target_bitrate_bps);
        let abr = AbrController::new(AbrConfig::new(
            minimum,
            config.target_bitrate_bps,
            config.target_bitrate_bps,
            ABR_INCREASE_INTERVAL,
            ABR_MAX_PARITY,
        )?)?;

        let mut audio = AudioSendState::new(AUDIO_CACHE_FRAMES);
        let session_id = config.session_id;
        let heartbeat_interval = config.heartbeat_interval;
        let queue = Arc::new(CommandQueue::new(config.queue_frames.max(1)));
        let thread_queue = Arc::clone(&queue);
        let stats = Arc::new(SenderStats::default());
        stats.dscp_marked.store(dscp_marked, Ordering::Relaxed);
        let thread_stats = Arc::clone(&stats);
        let uplink = match opener {
            Some(opener) => Some(UplinkThread::spawn(
                socket.try_clone()?,
                opener,
                Arc::clone(&queue),
                Arc::clone(&stats),
            )?),
            None => None,
        };
        let join = thread::Builder::new()
            .name("opv2-sender".to_string())
            .spawn(move || {
                sender_loop(
                    &thread_queue,
                    &socket,
                    &mut fragmenter,
                    &mut cache,
                    &mut pacer,
                    &mut audio,
                    &thread_stats,
                    session_id,
                    datagram_limit,
                    heartbeat_interval,
                    cipher.as_ref(),
                );
            })?;

        Ok(Self {
            queue: Some(queue),
            join: Some(join),
            uplink,
            stats,
            abr: Arc::new(Mutex::new(abr)),
            next_frame_id: AtomicU32::new(0),
            data_shards: config.data_shards,
            local_port,
        })
    }

    /// Queues one encoded access unit.
    ///
    /// The background thread assigns the frame id, so the caller does not need
    /// to coordinate with the receiver. The data is copied before returning.
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::Closed`] after shutdown or
    /// [`SenderError::EmptyFrame`] for an empty access unit. A full queue
    /// evicts an older frame instead of blocking the encoder.
    pub fn send_frame(&self, data: &[u8], pts_us: u32, keyframe: bool) -> Result<u32, SenderError> {
        if data.is_empty() {
            return Err(SenderError::EmptyFrame);
        }
        let frame_id = self.next_frame_id.fetch_add(1, Ordering::Relaxed);
        let command = Command::Frame {
            frame_id,
            pts_us,
            keyframe,
            data: FrameData::Owned(data.to_vec()),
        };
        match self.queue.as_ref() {
            Some(queue) => {
                queue.push_frame(command, &self.stats)?;
                Ok(frame_id)
            }
            None => Err(SenderError::Closed),
        }
    }

    /// Queues one encoded access unit whose bytes remain owned by the caller
    /// until the release callback runs.
    ///
    /// # Safety
    ///
    /// `data` must be readable for `length` bytes until `release(context)` is
    /// invoked, and the release callback must be valid and run exactly once.
    /// This is the retained-buffer handoff used by the macOS Swift host.
    pub unsafe fn send_frame_borrowed(
        &self,
        data: NonNull<u8>,
        length: usize,
        pts_us: u32,
        keyframe: bool,
        context: *mut c_void,
        release: unsafe extern "C" fn(*mut c_void),
    ) -> Result<u32, SenderError> {
        if length == 0 {
            return Err(SenderError::EmptyFrame);
        }
        let frame_id = self.next_frame_id.fetch_add(1, Ordering::Relaxed);
        let command = Command::Frame {
            frame_id,
            pts_us,
            keyframe,
            data: FrameData::Borrowed(BorrowedFrame {
                ptr: data,
                len: length,
                context,
                release,
            }),
        };
        match self.queue.as_ref() {
            Some(queue) => {
                queue.push_frame(command, &self.stats)?;
                Ok(frame_id)
            }
            None => Err(SenderError::Closed),
        }
    }

    /// Queues one encoded audio frame (an Opus packet).
    ///
    /// The sender thread numbers it, adds any configured redundant copies of
    /// the previous frames, keeps it for NACK repair, and sends it ahead of the
    /// pacer: audio is ~100 kbit/s and must not wait behind a keyframe burst.
    /// Like video it is sealed with the pairing key when one is configured.
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::EmptyFrame`] for empty data and
    /// [`SenderError::Closed`] after shutdown.
    pub fn send_audio(
        &self,
        data: &[u8],
        pts_us: u64,
        format: AudioFormat,
    ) -> Result<(), SenderError> {
        if data.is_empty() {
            return Err(SenderError::EmptyFrame);
        }
        self.try_command(Command::Audio {
            pts_us,
            format,
            data: data.to_vec(),
        })
    }

    /// Sets how many previous audio frames each audio datagram repeats (0-3).
    ///
    /// # Errors
    ///
    /// Returns an error only when the sender is closed.
    pub fn set_audio_redundancy(&self, frames: u8) -> Result<(), SenderError> {
        self.try_command(Command::SetAudioRedundancy(frames))
    }

    /// Queues a retransmission request.
    ///
    /// A full control queue drops the request; the receiver's NACK policy
    /// retries while its retry budget remains.
    ///
    /// # Errors
    ///
    /// Returns an error only when the sender is closed.
    pub fn nack(&self, request: NackRequest) -> Result<(), SenderError> {
        self.try_command(Command::Nack(request))
    }

    /// Updates the pacing bitrate.
    ///
    /// # Errors
    ///
    /// Returns an error when the bitrate is zero or the sender is closed.
    pub fn set_bitrate(&self, target_bitrate_bps: u32) -> Result<(), SenderError> {
        if target_bitrate_bps == 0 {
            return Err(SenderError::InvalidConfig("bitrate is zero"));
        }
        self.try_command(Command::SetBitrate(target_bitrate_bps))
    }

    /// Updates the FEC parity count for subsequent frames.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid FEC shape or a closed sender.
    pub fn set_parity(&self, parity_shards: u8) -> Result<(), SenderError> {
        FecConfig::new(self.data_shards, parity_shards)?;
        self.try_command(Command::SetParity(parity_shards))
    }

    /// Applies one receiver report and returns the resulting decision.
    ///
    /// The ABR controller runs on the caller thread so a report can be answered
    /// immediately; only the pacer and fragmenter updates are queued.
    ///
    /// # Errors
    ///
    /// Returns an error if the sender is closed.
    pub fn feedback(&self, report: ReceiverReport) -> Result<AbrDecision, SenderError> {
        let mut abr = self.abr.lock().map_err(|_| SenderError::Closed)?;
        let decision = abr.update(report, Instant::now());
        drop(abr);
        if decision.changed {
            self.set_bitrate(decision.target_bitrate_bps)?;
            self.set_parity(decision.fec_parity_shards)?;
        }
        Ok(decision)
    }

    /// Returns the local UDP port used by this sender.
    ///
    /// Clients can send a single punch datagram to this port before the sender
    /// starts streaming, which keeps the return UDP path open on NATs and
    /// wireless APs that filter unsolicited inbound datagrams.
    #[must_use]
    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    /// Returns cumulative statistics.
    #[must_use]
    pub fn stats(&self) -> SenderStatsSnapshot {
        self.stats.snapshot()
    }

    fn try_command(&self, command: Command) -> Result<(), SenderError> {
        match self.queue.as_ref() {
            Some(queue) => queue.push_control(command, &self.stats),
            None => Err(SenderError::Closed),
        }
    }
}

impl Drop for ThreadedSender {
    fn drop(&mut self) {
        if let Some(queue) = self.queue.take() {
            queue.close();
        }
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            self.stats.send_errors.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(uplink) = self.uplink.take() {
            uplink.stop(&self.stats);
        }
    }
}

/// Reads sealed client NACKs from the connected sender socket.
#[derive(Debug)]
struct UplinkThread {
    stop: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

impl UplinkThread {
    fn spawn(
        socket: UdpSocket,
        opener: UplinkOpener,
        queue: Arc<CommandQueue>,
        stats: Arc<SenderStats>,
    ) -> Result<Self, SenderError> {
        socket.set_read_timeout(Some(UPLINK_READ_TIMEOUT))?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = thread::Builder::new()
            .name("opv2-uplink".to_string())
            .spawn(move || uplink_loop(&socket, opener, &queue, &stats, &thread_stop))?;
        Ok(Self { stop, join })
    }

    /// Signals the loop and waits for it; it wakes within one read timeout.
    fn stop(self, stats: &SenderStats) {
        self.stop.store(true, Ordering::Release);
        if self.join.join().is_err() {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn uplink_loop(
    socket: &UdpSocket,
    mut opener: UplinkOpener,
    queue: &CommandQueue,
    stats: &SenderStats,
    stop: &AtomicBool,
) {
    // Sealed NACKs are a few hundred bytes; anything longer than a media
    // datagram is not ours and fails authentication after truncation.
    let mut buffer = [0u8; crate::packet::MAX_DATAGRAM_SIZE];
    while !stop.load(Ordering::Acquire) {
        match socket.recv(&mut buffer) {
            Ok(length) => {
                match opener.open(buffer.get(..length).unwrap_or_default(), Instant::now()) {
                    Ok(request) => {
                        stats.uplink_nacks.fetch_add(1, Ordering::Relaxed);
                        if queue.push_control(Command::Nack(request), stats).is_err() {
                            break;
                        }
                    }
                    Err(_) => {
                        stats.uplink_rejected.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => thread::sleep(UPLINK_ERROR_BACKOFF),
        }
    }
}

/// Encoded access-unit storage owned either by the sender or by the platform
/// callback. A borrowed frame holds its backing buffer until this command is
/// sent, evicted, or the queue closes; the release callback runs exactly once.
enum FrameData {
    Owned(Vec<u8>),
    Borrowed(BorrowedFrame),
}

impl FrameData {
    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(data) => data,
            Self::Borrowed(data) => data.as_slice(),
        }
    }
}

impl fmt::Debug for FrameData {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FrameData")
            .field("len", &self.as_slice().len())
            .finish_non_exhaustive()
    }
}

/// A platform-owned encoded frame. The caller guarantees `ptr` is readable for
/// `len` bytes and that `release(context)` is safe exactly once.
struct BorrowedFrame {
    ptr: NonNull<u8>,
    len: usize,
    context: *mut c_void,
    release: unsafe extern "C" fn(*mut c_void),
}

impl BorrowedFrame {
    fn as_slice(&self) -> &[u8] {
        // SAFETY: The handoff contract guarantees the buffer remains valid and
        // readable until this frame is dropped.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl Drop for BorrowedFrame {
    fn drop(&mut self) {
        // SAFETY: The handoff contract requires the callback to be valid for
        // this context and to be invoked exactly once.
        unsafe { (self.release)(self.context) }
    }
}

// SAFETY: The pointer is only dereferenced by the sender thread, and the
// platform release callback keeps the backing allocation alive until Drop.
unsafe impl Send for BorrowedFrame {}

#[derive(Debug)]
enum Command {
    Frame {
        frame_id: u32,
        pts_us: u32,
        keyframe: bool,
        data: FrameData,
    },
    Audio {
        pts_us: u64,
        format: AudioFormat,
        data: Vec<u8>,
    },
    Nack(NackRequest),
    SetBitrate(u32),
    SetParity(u8),
    SetAudioRedundancy(u8),
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn sender_loop(
    queue: &CommandQueue,
    socket: &UdpSocket,
    fragmenter: &mut Fragmenter,
    cache: &mut RetransmitCache,
    pacer: &mut Pacer,
    audio: &mut AudioSendState,
    stats: &SenderStats,
    session_id: u32,
    datagram_limit: usize,
    heartbeat_interval: Duration,
    cipher: Option<&MediaCipher>,
) {
    let mut crypto_counter = crate::crypto::random_counter_base();
    let mut heartbeat_sequence = 0u32;
    let started = Instant::now();
    let mut next_heartbeat = started;
    let mut deferred_parity: VecDeque<(Instant, Vec<u8>)> = VecDeque::new();
    let mut parity = fragmenter.parity_shards();
    loop {
        let now = Instant::now();
        let mut wakeup = next_heartbeat;
        if let Some((due, _)) = deferred_parity.front() {
            wakeup = wakeup.min(*due);
        }
        let wait = wakeup.saturating_duration_since(now);
        match queue.pop_timeout(wait) {
            PopTimeout::Closed => break,
            PopTimeout::Timeout => {}
            PopTimeout::Command(command) => match command {
                Command::Frame {
                    frame_id,
                    pts_us,
                    keyframe,
                    data,
                } => {
                    let boosted = keyframe && parity < KEYFRAME_MIN_PARITY;
                    if boosted && fragmenter.set_parity_shards(KEYFRAME_MIN_PARITY).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let framed = fragmenter.fragment(FrameRef {
                        frame_id,
                        pts_us,
                        keyframe,
                        data: data.as_slice(),
                    });
                    if boosted && fragmenter.set_parity_shards(parity).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let Ok(packets) = framed else {
                        stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    if cache.insert_batch(&packets).is_err() {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let parity_due = Instant::now() + PARITY_SPREAD;
                    for packet in packets {
                        if is_parity(&packet) {
                            deferred_parity.push_back((parity_due, packet));
                            continue;
                        }
                        send_paced(
                            socket,
                            pacer,
                            &packet,
                            stats,
                            false,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                    stats.frames_sent.fetch_add(1, Ordering::Relaxed);
                }
                Command::Audio {
                    pts_us,
                    format,
                    data,
                } => match audio.next_datagram(session_id, datagram_limit, format, pts_us, &data) {
                    Ok(packet) => {
                        // Count before sending so a reader that has seen the
                        // datagram also sees the counter.
                        stats.audio_sent.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                    Err(_) => {
                        stats.send_errors.fetch_add(1, Ordering::Relaxed);
                    }
                },
                Command::SetAudioRedundancy(frames) => {
                    audio.set_redundancy(usize::from(frames));
                }
                Command::Nack(request) if request.fec_group_id == AUDIO_NACK_GROUP => {
                    for packet in audio.retransmit(&request) {
                        // Count before sending so a reader that has seen the
                        // datagram also sees the counter.
                        stats.audio_retransmits.fetch_add(1, Ordering::Relaxed);
                        send_once(
                            socket,
                            &packet,
                            stats,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                }
                Command::Nack(request) => {
                    for packet in cache.retransmit(&request) {
                        send_paced(
                            socket,
                            pacer,
                            &packet,
                            stats,
                            true,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                }
                Command::SetBitrate(bitrate) => {
                    if let Ok(config) =
                        PacerConfig::new(bitrate, PACING_MULTIPLIER, DEFAULT_BURST_BYTES)
                        && let Ok(next) = Pacer::new(config)
                    {
                        *pacer = next;
                    }
                }
                Command::SetParity(shards) => {
                    if fragmenter.set_parity_shards(shards).is_ok() {
                        parity = shards;
                    }
                }
            },
        }

        let now = Instant::now();
        while deferred_parity.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, packet)) = deferred_parity.pop_front() {
                send_paced(
                    socket,
                    pacer,
                    &packet,
                    stats,
                    false,
                    session_id,
                    cipher,
                    &mut crypto_counter,
                );
            }
        }

        let now = Instant::now();
        if now >= next_heartbeat {
            let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let packet = heartbeat_packet(session_id, heartbeat_sequence, elapsed_us);
            heartbeat_sequence = heartbeat_sequence.wrapping_add(1);
            // Count before sending so a reader that has seen the datagram
            // also sees the counter.
            stats.heartbeats_sent.fetch_add(1, Ordering::Relaxed);
            send_once(
                socket,
                &packet,
                stats,
                session_id,
                cipher,
                &mut crypto_counter,
            );
            next_heartbeat = now + heartbeat_interval;
        }
    }
}

fn is_parity(packet: &[u8]) -> bool {
    packet
        .get(5)
        .is_some_and(|flags| flags & crate::packet::PacketFlags::FEC_PARITY != 0)
}

fn heartbeat_packet(session_id: u32, sequence: u32, elapsed_us: u64) -> Vec<u8> {
    let payload = elapsed_us.to_be_bytes();
    let header = PacketHeader {
        packet_type: PacketType::Ping,
        flags: 0,
        session_id,
        sequence,
        frame_id: 0,
        pts_us: u32::try_from(elapsed_us & u64::from(u32::MAX)).unwrap_or(0),
        frame_size: 0,
        fragment_index: 0,
        fragment_count: 0,
        fec_group_id: 0,
        fec_index: 0,
        fec_data_count: 0,
        fec_parity_count: 0,
        payload_len: u16::try_from(HEARTBEAT_PAYLOAD_SIZE).unwrap_or(0),
        frame_checksum: frame_checksum(&payload),
    };
    header.encode(&payload).unwrap_or_default()
}

fn seal_packet<'a>(
    packet: &'a [u8],
    stats: &SenderStats,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
) -> Option<std::borrow::Cow<'a, [u8]>> {
    use std::borrow::Cow;
    if let Some(cipher) = cipher {
        if let Ok(sealed) = cipher.seal(session_id, *crypto_counter, packet) {
            *crypto_counter = (*crypto_counter).wrapping_add(1);
            Some(Cow::Owned(sealed))
        } else {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
            None
        }
    } else {
        Some(Cow::Borrowed(packet))
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
fn send_paced(
    socket: &UdpSocket,
    pacer: &mut Pacer,
    packet: &[u8],
    stats: &SenderStats,
    retransmit: bool,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
) {
    let Some(wire) = seal_packet(packet, stats, session_id, cipher, crypto_counter) else {
        return;
    };
    let bytes = u32::try_from(wire.len()).unwrap_or(u32::MAX);
    let delay = pacer.schedule(Instant::now(), bytes);
    if !delay.is_zero() {
        thread::sleep(delay);
    }
    match socket.send(&wire) {
        Ok(sent) => {
            stats.packets_sent.fetch_add(1, Ordering::Relaxed);
            stats
                .bytes_sent
                .fetch_add(u64::try_from(sent).unwrap_or(u64::MAX), Ordering::Relaxed);
            if retransmit {
                stats.retransmits.fetch_add(1, Ordering::Relaxed);
            }
        }
        Err(_) => {
            stats.send_errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn send_once(
    socket: &UdpSocket,
    packet: &[u8],
    stats: &SenderStats,
    session_id: u32,
    cipher: Option<&MediaCipher>,
    crypto_counter: &mut u64,
) {
    let Some(wire) = seal_packet(packet, stats, session_id, cipher, crypto_counter) else {
        return;
    };
    if socket.send(&wire).is_err() {
        stats.send_errors.fetch_add(1, Ordering::Relaxed);
    }
}

/// Sender setup and runtime errors.
#[derive(Debug, Error)]
pub enum SenderError {
    #[error("invalid sender configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("socket or thread error: {0}")]
    Io(#[from] std::io::Error),
    #[error("fragment error: {0}")]
    Fragment(#[from] FragmentError),
    #[error("FEC error: {0}")]
    Fec(#[from] FecError),
    #[error("retransmit cache error: {0}")]
    Retransmit(#[from] RetransmitError),
    #[error("pacer error: {0}")]
    Pacer(#[from] PacerError),
    #[error("media authentication error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("ABR error: {0}")]
    Abr(#[from] AbrError),
    #[error("send queue is full")]
    QueueFull,
    #[error("sender is closed")]
    Closed,
    #[error("frame is empty")]
    EmptyFrame,
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;
    use crate::packet::{HEADER_SIZE, PacketHeader};
    use std::net::UdpSocket;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn sends_a_frame_as_udp_datagrams() {
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let sender = ThreadedSender::new(SenderConfig {
            session_id: 77,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: Duration::from_secs(60),
        })
        .unwrap();

        let frame_id = sender
            .send_frame(&(0..37).collect::<Vec<u8>>(), 1234, false)
            .unwrap();
        let received = receive_media(&sink, 7);
        assert_eq!(received.len(), 7);
        for packet in &received {
            let (header, _) = PacketHeader::parse(packet).unwrap();
            assert_eq!(header.session_id, 77);
            assert_eq!(header.frame_id, frame_id);
            assert_eq!(header.frame_size, 37);
        }
        // The sender thread bumps its counters just after `send` returns, so
        // the last datagram can be read here before its increment lands.
        let deadline = Instant::now() + Duration::from_secs(1);
        let mut stats = sender.stats();
        while stats.packets_sent < 7 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
            stats = sender.stats();
        }
        assert_eq!(stats.frames_sent, 1);
        assert_eq!(stats.packets_sent, 7);
        assert_eq!(stats.dropped_frames, 0);
        assert!(
            stats.dscp_marked || cfg!(windows),
            "unix stacks accept IP_TOS"
        );
    }

    /// Collects `count` media datagrams, skipping idle heartbeats.
    fn receive_media(sink: &UdpSocket, count: usize) -> Vec<Vec<u8>> {
        let mut received = Vec::new();
        let mut buffer = [0u8; 256];
        for _ in 0..64 {
            let Ok((length, _)) = sink.recv_from(&mut buffer) else {
                break;
            };
            let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
            if header.packet_type.is_media() {
                received.push(buffer[..length].to_vec());
            }
            if received.len() == count {
                break;
            }
        }
        received
    }

    #[test]
    fn parity_follows_data_after_the_spread_and_keyframes_get_more() {
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let sender = ThreadedSender::new(SenderConfig {
            session_id: 5,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: Duration::from_secs(60),
        })
        .unwrap();

        // 37 bytes = 5 fragments in groups of 4 + 1; a keyframe is boosted to
        // KEYFRAME_MIN_PARITY parity shards per group.
        sender
            .send_frame(&(0..37).collect::<Vec<u8>>(), 1, true)
            .unwrap();
        let expected = 5 + 2 * usize::from(KEYFRAME_MIN_PARITY);
        let started = Instant::now();
        let mut arrivals = Vec::new();
        let mut buffer = [0u8; 256];
        while arrivals.len() < expected {
            let (length, _) = sink.recv_from(&mut buffer).unwrap();
            let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
            if header.packet_type.is_media() {
                arrivals.push((header.packet_type, started.elapsed()));
            }
        }
        let first_parity = arrivals
            .iter()
            .position(|(kind, _)| *kind == crate::packet::PacketType::Parity)
            .unwrap();
        assert_eq!(first_parity, 5, "all data shards go out before any parity");
        assert!(
            arrivals[first_parity].1
                >= PARITY_SPREAD.checked_sub(Duration::from_millis(1)).unwrap()
        );

        // The boost is per keyframe: the next inter-frame uses the base parity.
        sender.send_frame(&[1, 2, 3], 2, false).unwrap();
        let next = receive_media(&sink, 2);
        let kinds: Vec<_> = next
            .iter()
            .map(|packet| PacketHeader::parse(packet).unwrap().0)
            .map(|header| (header.packet_type, header.fec_parity_count))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (crate::packet::PacketType::Video, 1),
                (crate::packet::PacketType::Parity, 1)
            ]
        );
    }

    #[test]
    fn queue_evicts_the_oldest_frame() {
        let queue = CommandQueue::new(2);
        let stats = SenderStats::default();
        for frame_id in 0..3 {
            queue
                .push_frame(
                    Command::Frame {
                        frame_id,
                        pts_us: frame_id,
                        keyframe: false,
                        data: FrameData::Owned(vec![frame_id as u8]),
                    },
                    &stats,
                )
                .unwrap();
        }
        let mut ids = Vec::new();
        queue.close();
        loop {
            match queue.pop_timeout(Duration::ZERO) {
                PopTimeout::Command(Command::Frame { frame_id, .. }) => ids.push(frame_id),
                PopTimeout::Command(_) => {}
                PopTimeout::Timeout | PopTimeout::Closed => break,
            }
        }
        assert_eq!(ids, vec![1, 2]);
        assert_eq!(stats.snapshot().dropped_frames, 1);
    }

    unsafe extern "C" fn release_borrowed(context: *mut c_void) {
        // SAFETY: The test hands over one Arc strong reference per frame.
        let count = unsafe { Arc::from_raw(context.cast::<AtomicUsize>()) };
        count.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn borrowed_frame_releases_once_on_eviction_and_close() {
        let released = Arc::new(AtomicUsize::new(0));
        let mut bytes = [1u8, 2, 3];
        let context = Arc::into_raw(Arc::clone(&released))
            .cast::<c_void>()
            .cast_mut();
        let stats = SenderStats::default();
        let queue = CommandQueue::new(1);
        queue
            .push_frame(
                Command::Frame {
                    frame_id: 1,
                    pts_us: 1,
                    keyframe: false,
                    data: FrameData::Borrowed(BorrowedFrame {
                        ptr: NonNull::new(bytes.as_mut_ptr()).unwrap(),
                        len: bytes.len(),
                        context,
                        release: release_borrowed,
                    }),
                },
                &stats,
            )
            .unwrap();
        queue
            .push_frame(
                Command::Frame {
                    frame_id: 2,
                    pts_us: 2,
                    keyframe: false,
                    data: FrameData::Owned(vec![4]),
                },
                &stats,
            )
            .unwrap();
        assert_eq!(released.load(Ordering::SeqCst), 1);
        drop(queue);

        let mut bytes = [5u8, 6];
        let context = Arc::into_raw(Arc::clone(&released))
            .cast::<c_void>()
            .cast_mut();
        let queue = CommandQueue::new(1);
        queue
            .push_frame(
                Command::Frame {
                    frame_id: 3,
                    pts_us: 3,
                    keyframe: false,
                    data: FrameData::Borrowed(BorrowedFrame {
                        ptr: NonNull::new(bytes.as_mut_ptr()).unwrap(),
                        len: bytes.len(),
                        context,
                        release: release_borrowed,
                    }),
                },
                &stats,
            )
            .unwrap();
        queue.close();
        drop(queue);
        assert_eq!(released.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn sends_idle_heartbeats_without_frames() {
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let sender = ThreadedSender::new(SenderConfig {
            session_id: 91,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: Duration::from_millis(50),
        })
        .unwrap();

        let mut buffer = [0u8; 128];
        for _ in 0..3 {
            let (length, _) = sink.recv_from(&mut buffer).unwrap();
            let (header, payload) = PacketHeader::parse(&buffer[..length]).unwrap();
            assert_eq!(header.packet_type, crate::packet::PacketType::Ping);
            assert_eq!(header.session_id, 91);
            assert_eq!(payload.len(), 8);
        }
        assert!(sender.stats().heartbeats_sent >= 3);
    }

    #[test]
    fn reports_a_stable_nonzero_local_port_for_udp_punch() {
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let sender = ThreadedSender::new(SenderConfig {
            session_id: 19,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
        })
        .unwrap();
        let port = sender.local_port();
        assert_ne!(port, 0);
        assert_eq!(sender.local_port(), port);
        // The same socket must remain able to send after a client punch. On
        // loopback the punch itself only proves the advertised port is live.
        let client = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        client
            .send_to(&[0u8], ("127.0.0.1", port))
            .expect("punch datagram");
        sender
            .send_frame(&[1, 2, 3], 7, true)
            .expect("frame after punch");
        let mut buffer = [0u8; 128];
        sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let _ = sink.recv_from(&mut buffer).expect("sender still emits");
    }

    #[test]
    fn sends_sealed_audio_ahead_of_video_and_repairs_audio_nacks() {
        use crate::audio::{AUDIO_NACK_GROUP, AudioDatagram};
        let token = [9u8; 32];
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let sender = ThreadedSender::new_authenticated(
            SenderConfig {
                session_id: 21,
                peer: sink.local_addr().unwrap(),
                target_bitrate_bps: 8_000_000,
                data_shards: 4,
                parity_shards: 1,
                queue_frames: 8,
                max_datagram_size: SenderConfig::default_max_datagram_size(),
                heartbeat_interval: Duration::from_secs(60),
            },
            &token,
        )
        .unwrap();
        let format = AudioFormat {
            sample_rate: 48_000,
            channels: 2,
            frame_duration_us: 20_000,
        };
        sender.set_audio_redundancy(1).unwrap();
        sender.send_audio(&[1; 200], 0, format).unwrap();
        sender.send_audio(&[2; 200], 20_000, format).unwrap();
        sender
            .nack(NackRequest {
                frame_id: 0,
                pts_us: 0,
                fec_group_id: AUDIO_NACK_GROUP,
                indices: vec![0],
            })
            .unwrap();

        let cipher = MediaCipher::from_token(&token).unwrap();
        let mut audio = Vec::new();
        let mut buffer = [0u8; 2048];
        while audio.len() < 3 {
            let (length, _) = sink.recv_from(&mut buffer).unwrap();
            assert!(
                PacketHeader::parse(&buffer[..length]).is_err()
                    || buffer[5] & crate::crypto::AUTHENTICATED_FLAG != 0,
                "paired audio is never plaintext"
            );
            let (_, plain) = cipher.open(21, &buffer[..length]).unwrap();
            let (header, payload) = PacketHeader::parse(&plain).unwrap();
            if header.packet_type == PacketType::Audio {
                audio.push((
                    header.is_retransmit(),
                    AudioDatagram::from_packet(&header, payload).unwrap(),
                ));
            }
        }
        let sequences: Vec<Vec<u32>> = audio
            .iter()
            .map(|(_, datagram)| datagram.frames.iter().map(|f| f.sequence).collect())
            .collect();
        assert_eq!(sequences, vec![vec![0], vec![1, 0], vec![0]]);
        assert!(!audio[0].0 && !audio[1].0 && audio[2].0);
        let stats = sender.stats();
        assert_eq!(stats.audio_sent, 2);
        assert_eq!(stats.audio_retransmits, 1);
        assert!(sender.send_audio(&[], 0, format).is_err());
    }

    #[test]
    fn authenticated_sender_answers_sealed_udp_nacks_once() {
        let token = [5u8; 32];
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        sink.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let sender = ThreadedSender::new_authenticated(
            SenderConfig {
                session_id: 33,
                peer: sink.local_addr().unwrap(),
                target_bitrate_bps: 8_000_000,
                data_shards: 4,
                parity_shards: 1,
                queue_frames: 4,
                max_datagram_size: HEADER_SIZE + AUTH_OVERHEAD + 8,
                heartbeat_interval: Duration::from_secs(60),
            },
            &token,
        )
        .unwrap();
        let host = ("127.0.0.1", sender.local_port());
        let downlink = MediaCipher::from_token(&token).unwrap();
        let frame_id = sender.send_frame(&[1, 2, 3], 9, false).unwrap();

        // Drain the original frame (one data shard, one parity shard).
        let retransmits = |sink: &UdpSocket| {
            let mut count = 0;
            let mut buffer = [0u8; 256];
            while let Ok((length, _)) = sink.recv_from(&mut buffer) {
                let (_, plain) = downlink.open(33, &buffer[..length]).unwrap();
                let (header, _) = PacketHeader::parse(&plain).unwrap();
                if header.packet_type.is_media() && header.is_retransmit() {
                    count += 1;
                }
            }
            count
        };
        assert_eq!(retransmits(&sink), 0);

        // A plaintext NACK and the punch byte are ignored.
        let request = NackRequest {
            frame_id,
            pts_us: 9,
            fec_group_id: 0,
            indices: vec![0],
        };
        sink.send_to(&[0u8], host).unwrap();
        sink.send_to(&crate::control::encode_nack(&request).unwrap(), host)
            .unwrap();
        assert_eq!(retransmits(&sink), 0);

        // The sealed NACK is sent twice; only the first copy is answered.
        let mut sealer = crate::uplink::UplinkSealer::from_token(33, &token).unwrap();
        let datagram = sealer.seal_nack(&request).unwrap();
        sink.send_to(&datagram, host).unwrap();
        sink.send_to(&datagram, host).unwrap();
        assert_eq!(retransmits(&sink), 1);
        let stats = sender.stats();
        assert_eq!(stats.uplink_nacks, 1);
        assert_eq!(stats.uplink_rejected, 3);
        assert_eq!(stats.retransmits, 1);
    }

    #[test]
    fn plaintext_sender_does_not_read_uplink_nacks() {
        let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let sender = ThreadedSender::new(SenderConfig {
            session_id: 34,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: Duration::from_secs(60),
        })
        .unwrap();
        assert!(sender.uplink.is_none());
    }

    #[test]
    fn rejects_bad_config() {
        let peer = "127.0.0.1:9".parse().unwrap();
        assert!(
            ThreadedSender::new(SenderConfig {
                session_id: 1,
                peer,
                target_bitrate_bps: 0,
                data_shards: 4,
                parity_shards: 1,
                queue_frames: 4,
                max_datagram_size: HEADER_SIZE + 8,
                heartbeat_interval: SenderConfig::default_heartbeat_interval(),
            })
            .is_err()
        );
    }
}
