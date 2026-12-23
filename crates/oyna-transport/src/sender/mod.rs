//! Threaded OYN2 UDP sender.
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

mod command;
mod dev_loss;
mod pipeline;
mod queue;
#[cfg(test)]
mod tests;
mod uplink;

use command::{BorrowedFrame, Command, FrameData};
use pipeline::sender_loop;
use queue::CommandQueue;
use uplink::UplinkThread;

use std::ffi::c_void;
use std::net::{SocketAddr, UdpSocket};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::abr::{AbrConfig, AbrController, AbrDecision, AbrError, ReceiverReport};
use crate::audio::{AudioFormat, AudioSendState};
use crate::crypto::{AUTH_OVERHEAD, CryptoError, MediaCipher};
use crate::fec::{FecConfig, FecError};
use crate::fragment::{FragmentError, Fragmenter};
use crate::nack::NackRequest;
use crate::pacer::{Pacer, PacerConfig, PacerError};
use crate::retransmit::{RetransmitCache, RetransmitError};
use crate::uplink::UplinkOpener;

const DEFAULT_MAX_DATAGRAM_SIZE: usize = crate::packet::MAX_DATAGRAM_SIZE;
/// Eight 1.2 KB datagrams on desktop hosts: lets a typical 1080p60 P-frame
/// (~9-11 KB) leave in one Wi-Fi A-MPDU burst (~<1 ms) instead of artificially
/// pacing across 4-5 ms, while larger frames and IDRs are still smoothly paced
/// at `PACING_MULTIPLIER`. Mobile 2.4 GHz TX radios (Android host) have much
/// smaller TX rings and half-duplex contention, so keep a tighter 4-datagram
/// microburst there.
#[cfg(not(target_os = "android"))]
const DEFAULT_BURST_BYTES: u32 = 9_600;
#[cfg(target_os = "android")]
const DEFAULT_BURST_BYTES: u32 = 4_800;
const DEFAULT_CACHE_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_CACHE_FRAMES: usize = 120;
#[cfg(not(target_os = "android"))]
const PACING_MULTIPLIER: f64 = 2.5;
#[cfg(target_os = "android")]
const PACING_MULTIPLIER: f64 = 2.0;
/// Lower bound on the pacer's nominal bitrate so a temporary ABR dip to 1-2 Mbps
/// never throttles scene-cut frames or keyframes long enough to overflow the
/// bounded sender queue (`dropped_frames` -> IDR cascade -> 500 ms freeze).
#[cfg(not(target_os = "android"))]
const MIN_PACER_BITRATE_BPS: u32 = 4_000_000;
#[cfg(target_os = "android")]
const MIN_PACER_BITRATE_BPS: u32 = 2_000_000;
const ABR_INCREASE_INTERVAL: Duration = Duration::from_millis(250);
const ABR_MAX_PARITY: u8 = 4;
const HEARTBEAT_PAYLOAD_SIZE: usize = 8;
/// Parity leaves this long after its frame's data. Wi-Fi loses datagrams in
/// bursts (a failed aggregate takes several consecutive packets), so parity
/// sent back-to-back with the data it protects tends to die with it. A few
/// milliseconds of separation decorrelates the two at no cost to the
/// loss-free path, where the data alone completes the frame.
const PARITY_SPREAD: Duration = Duration::from_millis(3);
/// Keyframes are the costliest frames to lose (the receiver must wait for
/// another IDR), so they get at least this many parity shards per group.
const KEYFRAME_MIN_PARITY: u8 = 4;
/// DSCP AF41 (`0x22 << 2`), the WebRTC marking for interactive video. WMM maps
/// it to the AC_VI queue, which gets shorter contention windows and longer
/// transmit opportunities at the access point than best effort, so a backlog
/// built up while the client radio was briefly away drains sooner.
#[cfg(not(target_os = "android"))]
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
    /// Maximum UDP datagram size, including the 44-byte OYN2 header.
    pub max_datagram_size: usize,
    /// Idle heartbeat cadence. The sender emits an OYN2 ping even when the
    /// encoder is producing no frames, so a client can distinguish a static
    /// screen from a dead UDP path.
    pub heartbeat_interval: Duration,
    /// Whether delay-gradient congestion control was negotiated (OYN2).
    pub delay_gradient: bool,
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
        oyna_policy::HEARTBEAT_INTERVAL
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
    /// Idle OYN2 ping datagrams sent.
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
    /// Authenticated input datagrams accepted from the client (plan 10).
    pub uplink_inputs: u64,
    /// Input acknowledgements sent to the client (plan 10).
    pub input_acks_sent: u64,
    /// Rumble datagrams sent to the client (Phase 3 plan 03).
    pub rumble_sent: u64,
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
    uplink_inputs: AtomicU64,
    uplink_rejected: AtomicU64,
    input_acks_sent: AtomicU64,
    rumble_sent: AtomicU64,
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
            uplink_inputs: self.uplink_inputs.load(Ordering::Relaxed),
            input_acks_sent: self.input_acks_sent.load(Ordering::Relaxed),
            rumble_sent: self.rumble_sent.load(Ordering::Relaxed),
            uplink_rejected: self.uplink_rejected.load(Ordering::Relaxed),
        }
    }
}

/// Authenticated input datagrams, waiting for the host session to apply them.
///
/// Bounded and drop-oldest: input is realtime, so an old batch is worth less
/// than the newest one. The host drains it on its own loop and never blocks the
/// UDP thread.
#[derive(Debug)]
pub struct InputInbox {
    state: Mutex<InputState>,
    capacity: usize,
}

#[derive(Debug)]
struct InputState {
    queue: std::collections::VecDeque<Vec<u8>>,
    waiter: Option<std::task::Waker>,
}

impl InputInbox {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(InputState {
                queue: std::collections::VecDeque::with_capacity(capacity),
                waiter: None,
            }),
            capacity: capacity.max(1),
        }
    }

    fn push(&self, datagram: Vec<u8>) {
        let waiter = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if state.queue.len() == self.capacity {
                state.queue.pop_front();
            }
            state.queue.push_back(datagram);
            state.waiter.take()
        };
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }

    /// Takes the oldest waiting datagram.
    #[must_use]
    pub fn pop(&self) -> Option<Vec<u8>> {
        self.state.lock().ok()?.queue.pop_front()
    }

    async fn receive(&self) -> Option<Vec<u8>> {
        use std::task::Poll;
        std::future::poll_fn(|cx| {
            let Ok(mut state) = self.state.lock() else {
                return Poll::Ready(None);
            };
            if let Some(data) = state.queue.pop_front() {
                return Poll::Ready(Some(data));
            }
            // Register under the same lock as the empty check so a packet
            // cannot arrive between the check and going to sleep.
            state.waiter = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

/// How many authenticated input datagrams wait for the host loop.
const INPUT_INBOX_CAPACITY: usize = 64;

/// A sender runtime that owns a bounded queue and a background UDP thread.
#[derive(Debug)]
pub struct ThreadedSender {
    queue: Option<Arc<CommandQueue>>,
    join: Option<JoinHandle<()>>,
    uplink: Option<UplinkThread>,
    stats: Arc<SenderStats>,
    /// Authenticated input datagrams waiting for the host loop (plan 10).
    input: Arc<InputInbox>,
    abr: Arc<Mutex<AbrController>>,
    next_frame_id: AtomicU32,
    data_shards: u8,
    local_port: u16,
    buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    _qos_guard: Option<crate::qos_windows::QosFlowGuard>,
    _wifi_guard: Option<crate::wifi_windows::WlanMediaStreamingGuard>,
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

    /// Creates a sender whose OYN2 media datagrams are authenticated and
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
        let sock_ref = socket2::SockRef::from(&socket);
        if let Err(error) = sock_ref.set_send_buffer_size(1 << 20) {
            tracing::debug!(%error, "could not raise UDP send buffer size");
        }
        if let Err(error) = sock_ref.set_recv_buffer_size(512 << 10) {
            tracing::debug!(%error, "could not raise UDP receive buffer size");
        }
        // Qualcomm mobile Wi-Fi drivers map IP_TOS 0x88 (WMM AC_VI) onto a
        // small TX queue that drops bursts heavily on 2.4 GHz APs (measured
        // 4-20% loss at 5 pkt/s and 22-47% under load vs 0% on AC_BE), so keep
        // Android host sockets on AC_BE.
        #[cfg(not(target_os = "android"))]
        let mut dscp_marked = sock_ref.set_tos_v4(VIDEO_TOS).is_ok();
        #[cfg(target_os = "android")]
        let mut dscp_marked = false;
        let local_port = socket.local_addr()?.port();
        socket.connect(config.peer)?;

        let qos_guard = crate::qos_windows::apply_qwave_marking(
            &socket,
            config.peer,
            crate::qos_windows::QosTrafficType::AudioVideo,
        );
        if qos_guard.is_some() {
            dscp_marked = true;
        }
        let wifi_guard = crate::wifi_windows::enable_media_streaming_mode();
        let mut fragmenter = Fragmenter::new(
            config.session_id,
            datagram_limit,
            FecConfig::new(config.data_shards, config.parity_shards)?,
        )?;
        if config.delay_gradient {
            fragmenter.enable_send_time(true);
        }
        let mut cache = RetransmitCache::new(DEFAULT_CACHE_BYTES, DEFAULT_CACHE_FRAMES)?;
        let mut pacer = Pacer::new(PacerConfig::new(
            config.target_bitrate_bps.max(MIN_PACER_BITRATE_BPS),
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
        let input = Arc::new(InputInbox::new(INPUT_INBOX_CAPACITY));
        let uplink = match opener {
            Some(opener) => Some(UplinkThread::spawn(
                socket.try_clone()?,
                opener,
                Arc::clone(&queue),
                Arc::clone(&stats),
                Arc::clone(&input),
            )?),
            None => None,
        };
        let buffer_pool = Arc::new(Mutex::new(Vec::with_capacity(8)));
        let thread_pool = Arc::clone(&buffer_pool);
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
                    &thread_pool,
                );
            })?;

        Ok(Self {
            queue: Some(queue),
            join: Some(join),
            uplink,
            stats,
            input,
            abr: Arc::new(Mutex::new(abr)),
            next_frame_id: AtomicU32::new(0),
            data_shards: config.data_shards,
            local_port,
            buffer_pool,
            _qos_guard: qos_guard,
            _wifi_guard: wifi_guard,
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
    /// [`SenderError::EmptyFrame`] for an empty access unit, and
    /// [`SenderError::QueueFull`] while the network is behind: the frame is
    /// dropped, and so is every other one until the encoder makes a keyframe.
    pub fn send_frame(&self, data: &[u8], pts_us: u32, keyframe: bool) -> Result<u32, SenderError> {
        self.send_frame_tagged(data, pts_us, keyframe, None)
    }

    /// Queues one encoded access unit, stamped with the highest input sequence
    /// the host had applied when it was captured.
    ///
    /// The viewer knows when it sent that input, so the difference is the whole
    /// input-to-photon path (Phase 3 plan 14 M7). `None` sends an untagged frame,
    /// which is what desk mode does.
    ///
    /// # Errors
    ///
    /// Same as [`Self::send_frame`].
    pub fn send_frame_tagged(
        &self,
        data: &[u8],
        pts_us: u32,
        keyframe: bool,
        input_seq: Option<u32>,
    ) -> Result<u32, SenderError> {
        if data.is_empty() {
            return Err(SenderError::EmptyFrame);
        }
        let frame_id = self.next_frame_id.fetch_add(1, Ordering::Relaxed);
        let mut owned = self
            .buffer_pool
            .lock()
            .ok()
            .and_then(|mut pool| pool.pop())
            .unwrap_or_default();
        owned.clear();
        owned.extend_from_slice(data);
        let command = Command::Frame {
            frame_id,
            pts_us,
            keyframe,
            data: FrameData::Owned(owned),
            input_seq,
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
            input_seq: None,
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

    /// Updates the upper bitrate ceiling that ABR may ramp up to.
    ///
    /// # Errors
    ///
    /// Returns an error when the bitrate is zero or the sender is closed.
    pub fn set_max_bitrate(&self, max_bitrate_bps: u32) -> Result<(), SenderError> {
        if max_bitrate_bps == 0 {
            return Err(SenderError::InvalidConfig("bitrate is zero"));
        }
        let mut abr = self.abr.lock().map_err(|_| SenderError::Closed)?;
        abr.set_max_bitrate(max_bitrate_bps);
        Ok(())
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

    /// Enables or disables departure-time stamping for delay-gradient congestion control.
    ///
    /// # Errors
    ///
    /// Returns an error only when the sender is closed.
    pub fn set_delay_gradient(&self, enabled: bool) -> Result<(), SenderError> {
        self.try_command(Command::SetDelayGradient(enabled))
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

    /// Tells the client the highest input sequence fully applied (plan 10).
    ///
    /// Sent on the media socket as a sealed [`crate::packet::PacketType::InputAck`]
    /// datagram; the host calls it at most every 5 ms while input flows.
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::Closed`] after shutdown.
    pub fn input_ack(&self, highest_contiguous_seq: u32) -> Result<(), SenderError> {
        let queue = self.queue.as_ref().ok_or(SenderError::Closed)?;
        queue.push_control(Command::InputAck(highest_contiguous_seq), &self.stats)
    }

    /// Sends one rumble command to the client (Phase 3 plan 03).
    ///
    /// `payload` is the 7-byte body from `oyna_protocol::gamepad::Rumble`; the
    /// transport seals it like every other datagram and does not interpret it.
    /// The host repeats a non-zero command every 100 ms with a fresh ttl, so a
    /// lost datagram costs at most one repeat.
    ///
    /// # Errors
    ///
    /// Returns [`SenderError::Closed`] after shutdown.
    pub fn rumble(&self, payload: &[u8]) -> Result<(), SenderError> {
        let queue = self.queue.as_ref().ok_or(SenderError::Closed)?;
        queue.push_control(Command::Rumble(payload.to_vec()), &self.stats)
    }

    /// Takes one authenticated input datagram from the viewer, if any arrived
    /// (plan 10). The host decodes and applies it; the transport deliberately
    /// does not know the input format.
    #[must_use]
    pub fn poll_input(&self) -> Option<Vec<u8>> {
        self.input.pop()
    }

    /// Wait for the next authenticated input datagram. The host uses one
    /// consumer per sender. The synchronous FFI continues to use `poll_input`.
    pub async fn receive_input(&self) -> Option<Vec<u8>> {
        self.input.receive().await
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
