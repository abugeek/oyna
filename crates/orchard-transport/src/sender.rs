//! Threaded OPV2 UDP sender.
//!
//! The encoder callback must never block on fragmentation, Reed-Solomon parity,
//! pacing, or a UDP write. A bounded command queue decouples it from the sender
//! thread; when the queue is full the oldest video frame is evicted so the
//! viewer stays at the live edge instead of replaying a stale backlog. Dropping
//! a frame creates an id gap, which makes the receiver request a keyframe.
//!
//! NACKs and receiver reports enter through the same command queue. The sender
//! thread owns the fragmenter, retransmit cache, and pacer, so no transport
//! state is shared across threads except the atomics used for statistics and the
//! ABR controller.

use std::collections::VecDeque;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::abr::{AbrConfig, AbrController, AbrDecision, AbrError, ReceiverReport};
use crate::crypto::{CryptoError, MediaCipher, AUTH_OVERHEAD};
use crate::fec::{FecConfig, FecError};
use crate::fragment::{FragmentError, Fragmenter, FrameRef};
use crate::nack::NackRequest;
use crate::pacer::{Pacer, PacerConfig, PacerError};
use crate::packet::{frame_checksum, PacketHeader, PacketType};
use crate::retransmit::{RetransmitCache, RetransmitError};

const DEFAULT_MAX_DATAGRAM_SIZE: usize = crate::packet::MAX_DATAGRAM_SIZE;
const DEFAULT_BURST_BYTES: u32 = 9_600;
const DEFAULT_CACHE_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CACHE_FRAMES: usize = 120;
const PACING_MULTIPLIER: f64 = 2.75;
const ABR_INCREASE_INTERVAL: Duration = Duration::from_millis(250);
const ABR_MAX_PARITY: u8 = 4;
const HEARTBEAT_PAYLOAD_SIZE: usize = 8;
const MIN_HEARTBEAT_INTERVAL: Duration = Duration::from_millis(50);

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
    /// UDP send errors.
    pub send_errors: u64,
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
    send_errors: AtomicU64,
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
            send_errors: self.send_errors.load(Ordering::Relaxed),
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
    /// # Errors
    ///
    /// Returns [`SenderError::Crypto`] when the key cannot be initialized.
    pub fn new_authenticated(config: SenderConfig, token: &[u8; 32]) -> Result<Self, SenderError> {
        Self::new_inner(config, Some(*token))
    }

    fn new_inner(config: SenderConfig, token: Option<[u8; 32]>) -> Result<Self, SenderError> {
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

        let cipher = token.as_ref().map(MediaCipher::from_token).transpose()?;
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

        let session_id = config.session_id;
        let heartbeat_interval = config.heartbeat_interval;
        let queue = Arc::new(CommandQueue::new(config.queue_frames.max(1)));
        let thread_queue = Arc::clone(&queue);
        let stats = Arc::new(SenderStats::default());
        let thread_stats = Arc::clone(&stats);
        let join = thread::Builder::new()
            .name("opv2-sender".to_string())
            .spawn(move || {
                sender_loop(
                    &thread_queue,
                    &socket,
                    &mut fragmenter,
                    &mut cache,
                    &mut pacer,
                    &thread_stats,
                    session_id,
                    heartbeat_interval,
                    cipher.as_ref(),
                );
            })?;

        Ok(Self {
            queue: Some(queue),
            join: Some(join),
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
            data: data.to_vec(),
        };
        match self.queue.as_ref() {
            Some(queue) => {
                queue.push_frame(command, &self.stats)?;
                Ok(frame_id)
            }
            None => Err(SenderError::Closed),
        }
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
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[derive(Debug)]
enum Command {
    Frame {
        frame_id: u32,
        pts_us: u32,
        keyframe: bool,
        data: Vec<u8>,
    },
    Nack(NackRequest),
    SetBitrate(u32),
    SetParity(u8),
}

#[allow(clippy::too_many_arguments)]
fn sender_loop(
    queue: &CommandQueue,
    socket: &UdpSocket,
    fragmenter: &mut Fragmenter,
    cache: &mut RetransmitCache,
    pacer: &mut Pacer,
    stats: &SenderStats,
    session_id: u32,
    heartbeat_interval: Duration,
    cipher: Option<&MediaCipher>,
) {
    let mut crypto_counter = 0u64;
    let mut heartbeat_sequence = 0u32;
    let started = Instant::now();
    let mut next_heartbeat = started;
    loop {
        let now = Instant::now();
        let wait = next_heartbeat.saturating_duration_since(now);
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
                    let Ok(packets) = fragmenter.fragment(FrameRef {
                        frame_id,
                        pts_us,
                        keyframe,
                        data: &data,
                    }) else {
                        stats.dropped_frames.fetch_add(1, Ordering::Relaxed);
                        continue;
                    };
                    let _ = cache.insert_batch(&packets);
                    for packet in &packets {
                        send_paced(
                            socket,
                            pacer,
                            packet,
                            stats,
                            false,
                            session_id,
                            cipher,
                            &mut crypto_counter,
                        );
                    }
                    stats.frames_sent.fetch_add(1, Ordering::Relaxed);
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
                    {
                        if let Ok(next) = Pacer::new(config) {
                            *pacer = next;
                        }
                    }
                }
                Command::SetParity(parity) => {
                    let _ = fragmenter.set_parity_shards(parity);
                }
            },
        }

        let now = Instant::now();
        if now >= next_heartbeat {
            let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
            let packet = heartbeat_packet(session_id, heartbeat_sequence, elapsed_us);
            heartbeat_sequence = heartbeat_sequence.wrapping_add(1);
            send_once(
                socket,
                &packet,
                stats,
                session_id,
                cipher,
                &mut crypto_counter,
            );
            stats.heartbeats_sent.fetch_add(1, Ordering::Relaxed);
            next_heartbeat = now + heartbeat_interval;
        }
    }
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

#[allow(clippy::too_many_arguments)]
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
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::packet::{PacketHeader, HEADER_SIZE};
    use std::net::UdpSocket;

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
            .send_frame(&(0..37).collect::<Vec<u8>>(), 1234, true)
            .unwrap();
        let mut received = Vec::new();
        let mut buffer = [0u8; 256];
        for _ in 0..16 {
            let (length, _) = sink.recv_from(&mut buffer).unwrap();
            received.push(buffer[..length].to_vec());
            if received.len() == 7 {
                break;
            }
        }
        assert_eq!(received.len(), 7);
        for packet in &received {
            let (header, _) = PacketHeader::parse(packet).unwrap();
            assert_eq!(header.session_id, 77);
            assert_eq!(header.frame_id, frame_id);
            assert_eq!(header.frame_size, 37);
        }
        let stats = sender.stats();
        assert_eq!(stats.frames_sent, 1);
        assert_eq!(stats.packets_sent, 7);
        assert_eq!(stats.dropped_frames, 0);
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
                        data: vec![frame_id as u8],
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
    fn rejects_bad_config() {
        let peer = "127.0.0.1:9".parse().unwrap();
        assert!(ThreadedSender::new(SenderConfig {
            session_id: 1,
            peer,
            target_bitrate_bps: 0,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
        })
        .is_err());
    }
}
