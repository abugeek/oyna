//! One viewer's session: hello, codec choice, the media sink, the OYN1 control
//! loop, ABR and teardown.
//!
//! Nothing here is platform-specific. Pixels never enter this module: the
//! capture backend already encoded them and hands over [`EncodedFrame`], and
//! input leaves through [`crate::InputSink`] only when admission allows it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_device::{ApprovalHub, DeviceRuntime};
use oyna_protocol::{
    self as protocol, ACK_STATUS_BAD_REQUEST, ACK_STATUS_UNSUPPORTED, AudioMode, CONTROL_AUDIO,
    CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES, CONTROL_REQUEST_KEYFRAME,
    CONTROL_SELECT_DISPLAY, CONTROL_SET_BITRATE, CONTROL_SET_FPS, ControlEvent, FeedbackEvent,
    GamepadEvent, HEADER_SIZE, Hello, InputBatch, InputEvent, KeyEvent, MouseEvent,
    MultiDisplayCapability, NackEvent, PacketType, StreamClose, StreamOpen, TYPE_APPROVAL,
    TYPE_APPROVAL_REQUEST, TYPE_CLIPBOARD, TYPE_CONTROL, TYPE_FEEDBACK, TYPE_FILE_CANCEL,
    TYPE_FILE_DATA, TYPE_FILE_OFFER, TYPE_GAMEPAD, TYPE_HELLO, TYPE_INPUT_SEQ, TYPE_KEY,
    TYPE_MOUSE, TYPE_NACK, TYPE_PING, TYPE_TRUST, UdpInputCapability,
};

use oyna_transport::codec::{self, ClientRequest};
use oyna_transport::{
    MAX_DATAGRAM_SIZE, NackRequest, ReceiverReport, SenderConfig, ThreadedSender, UPLINK_NACK,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::audio_redundancy::AudioRedundancyTuner;
use crate::backend::{
    AudioConfig, AudioOutput, Backends, CaptureConfig, CaptureHandle, CaptureTarget,
    DEFAULT_AUDIO_BITRATE_BPS, DisplaySource, EncodedFrame, FrameSink, MuteGuard, ViewerScreen,
};
use crate::capabilities::Capabilities;
use crate::control::{ControlLimits, EncoderTarget, handle_control, rfb_buttons, scaled_dimension};
use crate::display_policy::DisplayPolicy;
use crate::engine::EngineConfig;
use crate::files::{SessionFiles, decline, refusal};
use crate::gamepad::{PadSlots, SharedPads};
use crate::input_udp::{InputPipeline, SharedInput};
use crate::parameter_sets::{ParameterSetCache, ensure_parameter_sets};
use crate::permissions::HostAction;
use crate::prompter::FilePrompt;
use crate::resume::ResumeTokenStore;
use crate::still::{RefineStep, StillRefiner};
use crate::streams::{DISPLAY_CHECK_INTERVAL, SessionStreams, Share, StreamContext, StreamSecrets};
use crate::takeover::{ActiveSessionInfo, SessionCoordinator};

/// Plan 16 types 31 and 33. `oyna_protocol` has the `PacketType` variants but
/// no free `TYPE_*` constants for them yet; read them from the enum so the two
/// spellings cannot drift apart.
const TYPE_STREAM_OPEN: u8 = protocol::PacketType::StreamOpen as u8;
const TYPE_STREAM_CLOSE: u8 = protocol::PacketType::StreamClose as u8;
const TYPE_PAD_ATTACH: u8 = protocol::PacketType::PadAttach as u8;
const TYPE_PAD_DETACH: u8 = protocol::PacketType::PadDetach as u8;
const TYPE_TOUCH: u8 = protocol::PacketType::Touch as u8;
const TYPE_PEN: u8 = protocol::PacketType::Pen as u8;

/// How often the host asks what its own cursor is doing (plan 07 M6).
const CURSOR_CHECK_INTERVAL: Duration = Duration::from_millis(100);

/// How often the host asks whether a full-screen game is in front (plan 02 M5).
///
/// The debounce is three seconds on and ten off, so a second of granularity is
/// a third of the shortest answer; anything finer would be a wake-up per frame
/// for no benefit.
const GAME_DETECT_TICK: Duration = Duration::from_secs(1);

/// The media keys one session may derive from.
///
/// `token` is the pairing token (or the TLS-exporter secret for a device
/// session); `nonce` is the per-session nonce that replaces the host-generated
/// one, when the handshake already fixed it. Both stay `None` on a plain
/// connection, whose OYN2 media is unsealed.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MediaKeys<'a> {
    pub(crate) token: Option<&'a [u8; 32]>,
    pub(crate) nonce: Option<&'a [u8; oyna_transport::SESSION_NONCE_LEN]>,
    /// Per-stream exporter keys for extra display streams (plan 16 MD2).
    /// `None` for a connection without a TLS exporter (plain TCP, the legacy
    /// pinned channel) and for any session whose host does not serve extra
    /// streams: such a session never sees `multiDisplay`.
    pub(crate) streams: Option<&'a StreamSecrets>,
}

/// A trusted-device session and the store to sync signed records with.
pub(crate) struct TrustSync {
    pub(crate) runtime: Arc<DeviceRuntime>,
    pub(crate) peer_key: [u8; 32],
    pub(crate) approvals: Option<Arc<ApprovalHub>>,
}

/// Read exactly one OYN1 frame from a stream.
///
/// The header is validated before the payload is allocated, so a corrupt
/// length field cannot make the host reserve 4 GiB.
pub(crate) async fn read_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; HEADER_SIZE];
    reader.read_exact(&mut header).await?;
    let header = protocol::decode_header(&header)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let length = header
        .payload_len_usize()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    let mut payload = vec![0u8; length];
    reader.read_exact(&mut payload).await?;
    Ok((header.raw_type, payload))
}

/// Encodes one session's video, timing samples and the parameter sets viewers
/// need to decode it.
pub(crate) struct MediaSink {
    sender: Option<Arc<ThreadedSender>>,
    write_tx: mpsc::Sender<Vec<u8>>,
    last_timing_us: AtomicU64,
    /// Armed only after the hello ACK is queued. Capture can start before the
    /// TCP writer flushes, so a timing packet must be blocked here rather than
    /// relying on the channel race.
    ready: AtomicBool,
    codec: u8,
    /// Shared with the capture backend through
    /// [`CaptureConfig::force_keyframe`]. A sender-side frame drop leaves a
    /// hole in the reference chain; ask the encoder for an IDR on the next
    /// frame so every codec recovers, even when AV1 hides the damage from the
    /// decoder.
    force_keyframe: Arc<AtomicBool>,
    last_dropped_frames: AtomicU64,
    /// Per session: concurrent viewers can run at different sizes, so their
    /// SPS/PPS/VPS and sequence headers must never be shared.
    parameter_sets: Mutex<ParameterSetCache>,
    /// Host-clock timestamp of the newest encoded frame, for the still-screen
    /// refinement pass (plan 07 M2).
    last_encoded_us: Arc<AtomicU64>,
    /// Paused state: when true, video frames are suppressed (Phase 2 D5).
    paused: Arc<AtomicBool>,
    /// Fallback state: when true, video frames are sent over TLS TCP instead of UDP (Phase 2 D7).
    fallback_tcp: Arc<AtomicBool>,
    /// Cached initial keyframe produced while encoder was warming during pre-connect (Phase 2 D8).
    warm_keyframe: Mutex<Option<(Vec<u8>, u32, u64)>>,
    /// The highest input sequence applied, stamped on every frame so the viewer
    /// can measure input-to-photon (Phase 3 plan 14 M7).
    input_tag: Arc<crate::input_tag::InputTag>,
}

impl MediaSink {
    // The session's shared flags are handed over individually because each is
    // also held by the capture or writer task; bundling them would mean
    // threading a struct through those too.
    #[expect(
        clippy::too_many_arguments,
        reason = "each argument is a distinct session-scoped handle"
    )]
    pub(crate) fn new(
        sender: Option<Arc<ThreadedSender>>,
        write_tx: mpsc::Sender<Vec<u8>>,
        codec: u8,
        force_keyframe: Arc<AtomicBool>,
        last_encoded_us: Arc<AtomicU64>,
        paused: Arc<AtomicBool>,
        fallback_tcp: Arc<AtomicBool>,
        input_tag: Arc<crate::input_tag::InputTag>,
    ) -> Self {
        Self {
            sender,
            write_tx,
            last_timing_us: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            codec,
            force_keyframe,
            last_dropped_frames: AtomicU64::new(0),
            parameter_sets: Mutex::new(HashMap::new()),
            last_encoded_us,
            paused,
            fallback_tcp,
            warm_keyframe: Mutex::new(None),
            input_tag,
        }
    }

    /// Opens the timing gate. Call only once the ACK is queued ahead of every
    /// timing and video packet.
    pub(crate) fn arm(&self) {
        self.ready.store(true, Ordering::Release);
    }

    /// Switches this session's video stream from OYN2 UDP to TLS TCP (Phase 2 D7).
    pub(crate) fn enable_tcp_fallback(&self) {
        self.fallback_tcp.store(true, Ordering::Relaxed);
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    /// Flushes the warm keyframe encoded during pre-connect (Phase 2 D8).
    pub(crate) fn flush_warm_keyframe(&self) -> bool {
        let warm = self.warm_keyframe.lock().ok().and_then(|mut g| g.take());
        let Some((data, pts_u32, pts_us)) = warm else {
            return false;
        };
        let use_udp = self.sender.is_some() && !self.fallback_tcp.load(Ordering::Relaxed);
        if use_udp {
            if let Some(sender) = &self.sender
                && let Err(error) = sender.send_frame(&data, pts_u32, true)
            {
                tracing::debug!(?error, "failed to send flushed warm keyframe over UDP");
            }
        } else if let Err(error) = self
            .write_tx
            .try_send(protocol::video_packet(pts_us, true, &data))
        {
            tracing::debug!(?error, "failed to send flushed warm keyframe over TCP");
        }
        true
    }

    fn note_sender_drops(&self) {
        let Some(sender) = &self.sender else {
            return;
        };
        let dropped = sender.stats().dropped_frames;
        let previous = self.last_dropped_frames.swap(dropped, Ordering::Relaxed);
        if dropped > previous {
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
    }
}

impl FrameSink for MediaSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        if self.paused.load(Ordering::Relaxed) {
            // Keep encoder warm during pre-connect (Phase 2 D8).
            if frame.keyframe {
                let augmented = ensure_parameter_sets(
                    &self.parameter_sets,
                    frame.data,
                    frame.keyframe,
                    self.codec,
                );
                let data = augmented.as_deref().unwrap_or(frame.data);
                let pts_u32 = u32::try_from(frame.pts_us).unwrap_or(0);
                if let Ok(mut guard) = self.warm_keyframe.lock() {
                    *guard = Some((data.to_vec(), pts_u32, frame.pts_us));
                }
            }
            return;
        }
        self.last_encoded_us
            .store(frame.send_host_us, Ordering::Relaxed);
        let augmented =
            ensure_parameter_sets(&self.parameter_sets, frame.data, frame.keyframe, self.codec);
        let data = augmented.as_deref().unwrap_or(frame.data);
        let pts_u32 = u32::try_from(frame.pts_us).unwrap_or(0);
        let use_udp = self.sender.is_some() && !self.fallback_tcp.load(Ordering::Relaxed);
        if use_udp {
            if let Some(sender) = &self.sender {
                self.note_sender_drops();
                if let Err(error) =
                    sender.send_frame_tagged(data, pts_u32, frame.keyframe, self.input_tag.get())
                {
                    tracing::debug!(?error, "OYN2 sender queue rejected a frame");
                }
                self.note_sender_drops();
            }
        } else if let Err(error) =
            self.write_tx
                .try_send(protocol::video_packet(frame.pts_us, frame.keyframe, data))
        {
            tracing::debug!(?error, "TCP video queue rejected a frame");
        }

        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let last = self.last_timing_us.load(Ordering::Relaxed);
        if (last == 0 || frame.send_host_us.saturating_sub(last) >= 500_000)
            && self
                .last_timing_us
                .compare_exchange(
                    last,
                    frame.send_host_us,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
        {
            let encode_us = u32::try_from(frame.send_host_us.saturating_sub(frame.capture_host_us))
                .unwrap_or(u32::MAX);
            if let Err(error) = self.write_tx.try_send(protocol::timing_packet(
                pts_u32,
                frame.capture_host_us,
                frame.send_host_us,
                encode_us,
            )) {
                tracing::debug!(?error, "write_tx.try_send failed");
            }
        }
    }
}

/// Serves one admitted viewer until it disconnects or the protocol fails.
#[allow(clippy::cast_precision_loss)] // display points are f32 on the wire
pub(crate) async fn serve_client<S>(
    stream: S,
    peer: SocketAddr,
    config: &EngineConfig,
    backends: &Backends,
    access: ViewerAccess,
    keys: MediaKeys<'_>,
    trust: Option<&TrustSync>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    serve_client_with_continuity(
        stream, peer, config, backends, access, keys, trust, None, None, None, None,
    )
    .await
}

/// Serves one admitted viewer with session continuity (fast resume & takeover support).
#[allow(clippy::cast_precision_loss, clippy::too_many_arguments)]
pub(crate) async fn serve_client_with_continuity<S>(
    stream: S,
    peer: SocketAddr,
    config: &EngineConfig,
    backends: &Backends,
    mut access: ViewerAccess,
    keys: MediaKeys<'_>,
    trust: Option<&TrustSync>,
    coordinator: Option<&Arc<SessionCoordinator>>,
    resume_tokens: Option<&Arc<ResumeTokenStore>>,
    session_info: Option<ActiveSessionInfo>,
    initial_hello: Option<Hello>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let local_client =
        peer.ip().is_loopback() || oyna_bonjour_discovery::get_local_ip_set().contains(&peer.ip());
    if local_client {
        tracing::warn!(
            %peer,
            "local loopback client: relative mouse injection is disabled to prevent cursor feedback"
        );
    }
    backends
        .observer
        .session_started(peer, access.control_allowed(Instant::now()));
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let (packet_tx, mut packet_rx) = mpsc::channel::<Vec<u8>>(64);
    // Audio has its own queue and the writer polls it first. A video or
    // control burst must not sit in front of a 20 ms audio buffer on TCP.
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                Some(packet) = audio_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                Some(packet) = packet_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let (_registration, mut takeover_rx, mut notice_rx) = match (coordinator, session_info.clone())
    {
        (Some(coord), Some(info)) => {
            let (reg, rx, n_rx) = coord.register(info);
            (Some(reg), Some(rx), Some(n_rx))
        }
        _ => (None, None, None),
    };

    let (hello, is_resumed) = if let Some(h) = initial_hello {
        (h, false)
    } else {
        let (kind, payload) = read_packet(&mut read_half)
            .await
            .map_err(|error| format!("read hello or resume: {error}"))?;
        match kind {
            TYPE_HELLO => {
                let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
                (hello, false)
            }
            protocol::TYPE_RESUME => {
                let resume = oyna_protocol::ResumeRequest::decode(&payload)
                    .map_err(|error| format!("malformed resume request: {error}"))?;
                let peer_key = trust
                    .map(|t| t.peer_key)
                    .or_else(|| session_info.as_ref().map(|i| i.peer_key));
                let valid = resume_tokens.is_some_and(|tokens| {
                    peer_key.is_some_and(|key| tokens.verify_and_consume(&resume.token, &key))
                });
                if !valid {
                    send_ack(
                        &packet_tx,
                        ACK_STATUS_BAD_REQUEST,
                        1,
                        0,
                        0,
                        0,
                        0,
                        0.0,
                        0.0,
                        0,
                        0,
                        0,
                    )
                    .await;
                    return Err("invalid or expired resume token".to_string());
                }
                tracing::info!(%peer, "fast resume token accepted; restoring session");
                let hello = Hello {
                    version: 1,
                    codec: 0,
                    flags: resume.flags,
                    width: 0,
                    height: 0,
                    fps: 0,
                    bitrate_kbps: 0,
                    quality: 0,
                    codec_mask: None,
                    udp_port: resume.udp_port,
                    udp_session: resume.udp_session,
                };
                (hello, true)
            }
            other => return Err(format!("expected hello or resume, got packet type {other}")),
        }
    };
    tracing::info!(
        version = hello.version,
        codec = hello.codec,
        flags = hello.flags,
        requested_width = hello.width,
        requested_height = hello.height,
        requested_fps = hello.fps,
        bitrate_kbps = hello.bitrate_kbps,
        quality = hello.quality,
        udp = hello.use_udp(),
        is_resumed,
        "client session initialized"
    );
    // Phase 3 plan 03 (P3): a viewer that asked to join as a controller-only
    // guest gets pads and nothing else, whatever the rest of its access says.
    if hello.is_controller_only() {
        access.mark_controller_only();
        tracing::info!(%peer, "controller-only guest: pads only, no desktop input");
    }
    if hello.version != 1 {
        send_ack(
            &packet_tx,
            ACK_STATUS_BAD_REQUEST,
            1,
            0,
            0,
            0,
            0,
            0.0,
            0.0,
            0,
            0,
            0,
        )
        .await;
        return Err(format!("unsupported protocol version {}", hello.version));
    }
    let host_codecs = backends.display.codecs();
    // Plan 17 WK1: a viewer is being served from here on, so this machine must
    // not idle-sleep. The guard is created after the hello (an idle TCP socket
    // that never speaks OYN1 must not keep a Mac awake) and dropped on every
    // return path below, including the error ones.
    let _power = backends
        .power
        .as_ref()
        .map(crate::power::SessionPower::hold);
    let chosen = if is_resumed && hello.codec == 0 {
        codec::select(
            ClientRequest {
                desired_wire: 1,
                mask: Some(0xff),
            },
            host_codecs,
        )
    } else {
        codec::select(
            ClientRequest {
                desired_wire: hello.codec,
                mask: hello.codec_mask,
            },
            host_codecs,
        )
    };
    let Some(chosen) = chosen else {
        send_ack(
            &packet_tx,
            ACK_STATUS_UNSUPPORTED,
            1,
            0,
            0,
            0,
            0,
            0.0,
            0.0,
            0,
            0,
            0,
        )
        .await;
        return Err(format!(
            "no common codec: client asked for {} (mask {:?}), host encodes {}",
            hello.codec,
            hello.codec_mask,
            host_codecs.txt_list()
        ));
    };
    let codec = chosen.wire_id();
    tracing::info!(%peer, codec = chosen.name(), "session codec selected");

    // Plan 11-M3: a host that can make a display shaped like the viewer's makes
    // one and captures it, so the game is on the display being captured without
    // anything having to be moved. The lease is held for the whole session and
    // puts the machine back when it drops.
    let lease = match (
        backends.display_selector.as_deref(),
        ViewerScreen::from_hello(&hello),
    ) {
        (Some(selector), Some(viewer)) => match selector.select(viewer) {
            Ok(lease) => {
                tracing::info!(
                    monitor = lease.monitor(),
                    width = viewer.width,
                    height = viewer.height,
                    refresh_millihz = viewer.refresh_millihz,
                    "capturing a display matched to the viewer's screen"
                );
                Some(lease)
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    "could not match the viewer's screen; using this PC's display"
                );
                None
            }
        },
        _ => None,
    };
    let monitor = lease
        .as_ref()
        .map_or(config.monitor, |lease| lease.monitor());

    // Plan 08 M1: the highest rate this host can produce, and the screen the
    // viewer is watching once it says. The two together cap the frame rate.
    let host_max_fps = backends.display.output_refresh_hz(monitor);
    let mut display_policy = DisplayPolicy::new(host_max_fps, config.fps);

    let display = backends.display.display(monitor)?;
    let width = display.width & !1;
    let height = display.height & !1;
    let target_width = u32::from(hello.width).clamp(320, width) & !1;
    let target_height = u32::from(hello.height).clamp(180, height) & !1;
    let fps = u32::from(hello.fps.max(1))
        .min(config.fps.max(1))
        .clamp(1, 240);
    // Plan 09-M5 parity: a viewer can ask the host to raise the display's
    // refresh rate to the frame rate it wants (hello flag bit 0). A panel that
    // cannot scan that fast caps the stream instead of duplicating frames.
    let fps = if hello.wants_match_refresh() {
        match backends.display.match_refresh(monitor, width, height, fps) {
            Some(actual) if actual < fps => {
                let actual = actual.clamp(1, 240);
                tracing::info!(requested = fps, actual, "display refresh limits the stream");
                actual
            }
            _ => fps,
        }
    } else {
        fps
    };
    let bitrate_kbps = hello
        .bitrate_kbps
        .max(1_000)
        .min(config.bitrate_kbps.max(1_000));
    let target_bitrate_bps = bitrate_kbps.saturating_mul(1_000);

    let media_token = keys.token;
    let media_nonce = keys.nonce;
    if let (Some(_), true) = (media_token, hello.use_udp()) {
        tracing::info!(%peer, "paired session using authenticated OYN2 UDP");
    }
    // A client that asked for per-session keys gets a fresh nonce; the ack carries it
    // inside the pinned TLS channel. Older clients keep the token-only key.
    // A device session already has both halves from the TLS exporter, so its
    // nonce is the one the client will use, not a new one.
    let session_nonce = if media_token.is_some() && hello.use_udp() && hello.wants_session_keys() {
        match media_nonce {
            Some(nonce) => Some(*nonce),
            None => match oyna_transport::new_session_nonce() {
                Ok(nonce) => Some(nonce),
                Err(error) => {
                    tracing::warn!(
                        ?error,
                        "session nonce unavailable; using the pairing-token key"
                    );
                    None
                }
            },
        }
    } else {
        None
    };
    let sender = if hello.use_udp() {
        let udp_port = hello.udp_port.unwrap_or(0);
        let session_id = hello.udp_session.unwrap_or(0);
        let peer_addr = SocketAddr::new(peer.ip(), udp_port);
        let config = SenderConfig {
            session_id,
            peer: peer_addr,
            target_bitrate_bps,
            data_shards: 10,
            // HEVC and AV1 are far less tolerant of a missing reference than
            // H.264; AV1 additionally loses the whole temporal unit's frame
            // header with any lost shard.
            // Spend the extra Wi-Fi airtime on two additional parity shards;
            // the receiver still drops a bad frame and requests an IDR if even
            // this cannot reconstruct it.
            parity_shards: if codec == codec::WIRE_H264 { 2 } else { 4 },
            // Keep the interactive queue short. The old eight-frame queue
            // could hold ~133 ms of stale video after a drawing burst.
            queue_frames: 4,
            max_datagram_size: MAX_DATAGRAM_SIZE,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
            delay_gradient: hello.wants_delay_gradient(),
        };
        let created = match (media_token, session_nonce.as_ref()) {
            (Some(token), Some(nonce)) => {
                ThreadedSender::new_authenticated_session(config, token, nonce)
            }
            (Some(token), None) => ThreadedSender::new_authenticated(config, token),
            (None, _) => ThreadedSender::new(config),
        };
        match created {
            Ok(sender) => Some(Arc::new(sender)),
            Err(error) => {
                tracing::warn!(?error, "OYN2 sender failed; falling back to TCP video");
                None
            }
        }
    } else {
        None
    };
    let transport = u8::from(sender.is_some());
    // An authenticated sender reads sealed client NACKs from its UDP socket.
    let uplink_flags = if sender.is_some() && media_token.is_some() {
        UPLINK_NACK
            | if session_nonce.is_some() {
                oyna_transport::SESSION_KEYS
            } else {
                0
            }
            | if hello.wants_delay_gradient() {
                protocol::UPLINK_DELAY_GRADIENT
            } else {
                0
            }
    } else {
        0
    };
    // Only advertise the nonce when a sender exists to use it.
    let session_nonce = session_nonce.filter(|_| sender.is_some());
    if session_nonce.is_some() {
        tracing::info!(%peer, "OYN2 media sealed with a per-session key");
    }
    let is_preconnect = hello.wants_preconnect();
    if is_preconnect {
        tracing::info!(%peer, "viewer opened pre-connect session; warming encoder (Phase 2 D8)");
    }
    let force_keyframe = Arc::new(AtomicBool::new(is_resumed || is_preconnect));
    let last_encoded_us = Arc::new(AtomicU64::new(0));
    let paused = Arc::new(AtomicBool::new(is_preconnect));
    let mut preconnect_deadline =
        is_preconnect.then(|| tokio::time::Instant::now() + Duration::from_millis(3500));
    let fallback_tcp = Arc::new(AtomicBool::new(false));
    // The capture increments this for every frame whose content changed; the
    // still detector runs on its own timer (see below) and reads it.
    let motion_frames = Arc::new(AtomicU64::new(0));
    // Phase 3 plan 14 M7: the highest input sequence applied, stamped on every
    // captured frame so the viewer can measure input-to-photon without a camera.
    let input_tag = Arc::new(crate::input_tag::InputTag::new());
    let sink = Arc::new(MediaSink::new(
        sender.clone(),
        packet_tx.clone(),
        codec,
        Arc::clone(&force_keyframe),
        Arc::clone(&last_encoded_us),
        Arc::clone(&paused),
        Arc::clone(&fallback_tcp),
        Arc::clone(&input_tag),
    ));
    send_ack_with_nonce(
        &packet_tx,
        0,
        codec,
        u16::try_from(target_width).unwrap_or(0),
        u16::try_from(target_height).unwrap_or(0),
        u16::try_from(fps).unwrap_or(0),
        0,
        width as f32,
        height as f32,
        transport,
        sender.as_ref().map_or(0, |sender| sender.local_port()),
        uplink_flags,
        session_nonce.as_ref(),
    )
    .await;

    // Issue and send single-use fast resume token to trusted viewer (Phase 2 D8 / SC2).
    let peer_key = trust
        .map(|t| t.peer_key)
        .or_else(|| session_info.as_ref().map(|i| i.peer_key));
    if let (Some(tokens), Some(key)) = (resume_tokens, peer_key) {
        let new_token = tokens.issue(key);
        let token_pkt = oyna_protocol::resume_token_packet(&new_token);
        if let Err(error) = packet_tx.send(token_pkt).await {
            tracing::debug!(?error, "failed to send resume token");
        }
    }
    // Signed introductions and revocations go right after the ack, before any
    // video. Receiving never needs an unlock; sending does, which is why a
    // failure is non-fatal for the session.
    if let Some(trust) = trust {
        // Off the session's path: the unlock can wait on a person (Windows
        // Hello, Touch ID) for as long as they take, and the picture must not
        // wait with it. The records follow whenever the unlock is answered;
        // the viewer applies them whenever they arrive.
        {
            let runtime = Arc::clone(&trust.runtime);
            let peer_key = trust.peer_key;
            let tx = packet_tx.clone();
            tokio::spawn(async move {
                let built =
                    tokio::task::spawn_blocking(move || runtime.records_for(&peer_key)).await;
                match built {
                    Ok(Ok(records)) => {
                        tracing::info!(count = records.len(), %peer, "sending signed trust records");
                        for record in records {
                            if tx
                                .send(protocol::packet(TYPE_TRUST, 0, &record))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(%error, %peer, "could not build trust records");
                    }
                    Err(error) => {
                        tracing::warn!(%error, %peer, "the trust records task failed");
                    }
                }
            });
        }
        // Plan 14 PR2: the advertising key goes right after the trust records,
        // and only on a session whose peer passed the trust check. It is the
        // key behind the daily mDNS rid; a stranger never sees it.
        let advertising_key = trust.runtime.advertising_key();
        if packet_tx
            .send(protocol::packet(
                protocol::TYPE_ADV_KEY,
                0,
                advertising_key.as_bytes(),
            ))
            .await
            .is_err()
        {
            tracing::debug!(%peer, "could not send the advertising key");
        }
        if let Some(hub) = trust.approvals.as_ref() {
            if let Some(pending) = hub.pending()
                && packet_tx
                    .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &pending))
                    .await
                    .is_err()
            {
                tracing::debug!(%peer, "could not send the pending approval request");
            }
            let mut requests = hub.subscribe();
            let tx = packet_tx.clone();
            tokio::spawn(async move {
                while let Ok(request) = requests.recv().await {
                    if tx
                        .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &request))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
    }
    // Plan 10: sealed input over UDP is offered only when the session already
    // has an authenticated OYN2 sender, because an unsealed input datagram is
    // dropped (plan 13 rule 1). The viewer keeps TCP until it sees this.
    let udp_offered = (sender.is_some() && media_token.is_some()).then(UdpInputCapability::current);
    // The ACK is now queued ahead of every timing/video packet. Arm the gate
    // before capture starts so no early encoded frame can precede the ACK.
    sink.arm();
    // Control 21 picks off / PCM / Opus; audio starts off.
    let audio_mode = Arc::new(AtomicU8::new(AudioMode::Off as u8));
    // Game mode halves the audio frame to 10 ms (Phase 3 plan 12 M1). The
    // capture thread reads this flag, so the switch costs no restart.
    let audio_game = Arc::new(AtomicBool::new(false));
    let audio_stop = Arc::new(AtomicBool::new(false));
    // Audio and video share one session epoch so both PTS streams land on the
    // same client playout clock.
    let epoch_us = Arc::new(AtomicU64::new(backends.clock.now_us()));
    let audio_bitrate_bps = i32::try_from(config.audio_bitrate_kbps.saturating_mul(1_000))
        .unwrap_or(DEFAULT_AUDIO_BITRATE_BPS);
    let audio_started = backends.audio.as_ref().map(|audio| {
        audio.start(AudioConfig {
            output: AudioOutput {
                packet_tx: audio_tx.clone(),
                sender: sender.clone(),
            },
            mode: Arc::clone(&audio_mode),
            game: Arc::clone(&audio_game),
            stop: Arc::clone(&audio_stop),
            epoch_us: Arc::clone(&epoch_us),
            bitrate_bps: audio_bitrate_bps,
            redundancy: config.audio_redundancy,
        })
    });
    let audio_capture = match audio_started {
        Some(Ok(capture)) => Some(capture),
        Some(Err(error)) => {
            tracing::warn!(%error, "system audio capture unavailable");
            None
        }
        None => None,
    };
    let audio_available = audio_capture.is_some();
    let opus_offered = audio_available
        && config.opus
        && backends
            .audio
            .as_ref()
            .is_some_and(|audio| audio.opus_available());
    // Plan 18 SC4 / Phase 2 D5: host laptop speaker mute guard while casting/streaming audio.
    let mut speaker_mute_guard: Option<Box<dyn MuteGuard>> = None;
    let mut speaker_mute_enabled = true;
    // Incoming files: one sink per session, opened before the capabilities are
    // sent so a destination this Mac cannot use is advertised as "no files"
    // rather than failing halfway through a transfer.
    // A visitor is asked per transfer; this remembers the answer for the
    // transfer that is running. Trusted devices never prompt.
    let mut visitor_files_ok = false;
    let mut files = if access.may_eventually_allow(HostAction::FileTransfer) {
        match backends.files.as_ref() {
            Some(source) => match source.open() {
                Ok(sink) => Some(SessionFiles::new(sink)),
                Err(error) => {
                    tracing::warn!(%error, "file receiving unavailable for this session");
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    let multi_offered =
        multi_display_offer(backends.display.as_ref(), keys.streams.is_some(), access);
    // Phase 3 plan 03: advertise pads only when this host can inject one and
    // the viewer may send gamepad input. A viewer that sees no `gamepad` object
    // never attaches a pad.
    let gamepad_offered = {
        let pads = lock_pads(&backends.gamepads);
        (pads.available() && access.allows(HostAction::GamepadInput, Instant::now()))
            .then(oyna_protocol::GamepadCapability::current)
    };
    // Phase 3 plan 02: game mode is offered only where a virtual pad can exist
    // (G1: the Windows host). A viewer that sees no `game` object hides the
    // Desk/Game switch and never sends `SET_MODE`.
    let game_offered = gamepad_offered.map(|_| oyna_protocol::GameCapability::current());
    let capabilities = Capabilities::new(
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        audio_available,
        opus_offered,
        backends.display.display_name(),
    )
    .with_files(files.as_ref().map(SessionFiles::capability))
    .with_multi_display(multi_offered)
    .with_wake(wake_interfaces(trust.is_some(), backends.wake.as_deref()))
    .with_udp_input(udp_offered)
    .with_gamepad(gamepad_offered)
    .with_game(game_offered)
    // Phase 3 plan 08 M1: the highest frame rate this host can produce. A
    // viewer combines it with its own screen's refresh, so a 120 Hz tablet on a
    // 60 Hz PC is not asked for frames that never arrive.
    .with_max_fps(host_max_fps)
    .with_adv_key(trust.is_some())
    // Plan 07 M6: only a host that can read its own cursor advertises this.
    .with_cursor(
        backends
            .cursor
            .is_some()
            .then(oyna_protocol::CursorCapability::current),
    );
    if let Err(error) = packet_tx.send(capabilities.packet()).await {
        tracing::debug!(?error, "packet_tx.send failed");
    }

    let mut capture: Option<Box<dyn CaptureHandle>> = match backends.display.open(
        CaptureConfig {
            display_index: monitor,
            display_width: width,
            display_height: height,
            width: target_width,
            height: target_height,
            fps,
            bitrate_bps: target_bitrate_bps,
            codec,
            encode_quality: config.encode_quality,
            epoch_us: Arc::clone(&epoch_us),
            stop: Arc::new(AtomicBool::new(false)),
            force_keyframe: Arc::clone(&force_keyframe),
            motion_frames: Arc::clone(&motion_frames),
        },
        sink.clone() as Arc<dyn FrameSink>,
    ) {
        Ok(mut handle) => {
            // A viewer that attaches to a still desktop must get a decodable
            // first frame. The Swift host requests one after the hello ack;
            // the engine asks the backend directly, before any frame can be
            // sent, so the very first encoded frame is an IDR.
            handle.request_keyframe();
            Some(handle)
        }
        Err(error) => {
            tracing::error!(%error, "capture failed to start");
            None
        }
    };
    tracing::info!(
        source_width = width,
        source_height = height,
        width = target_width,
        height = target_height,
        fps,
        bitrate_kbps,
        transport,
        codec,
        multi_display = multi_offered.is_some(),
        "streaming"
    );

    // Plan 16 MD2: the extra pipelines. The manager owns them; this loop owns
    // the messages and stream 0, whose capture handle lives above.
    let mut display_streams =
        SessionStreams::new(monitor, fps, target_bitrate_bps, config.fps.max(1));
    let mut last_display_check = Instant::now();

    let mut encoder_target =
        EncoderTarget::new(target_width, target_height, target_bitrate_bps, fps);
    let mut audio_redundancy = AudioRedundancyTuner::new(config.audio_redundancy);
    // One injector and one input sequencer shared by the TCP loop and the UDP
    // poll task: whichever path delivers a sequence first applies it, and the
    // other copy is dropped (plan 10 M2).
    let input: Arc<SharedInput> = Arc::new(Mutex::new((
        backends.input.open(width, height),
        InputPipeline::new(),
    )));
    // Phase 3 plan 03: this session's identity in the host-wide pad slot map.
    let viewer_id = crate::gamepad::next_viewer_id();
    let pads = Arc::clone(&backends.gamepads);
    // Phase 3 plan 02: the host's half of the Desk/Game rule table. The viewer
    // keeps the same table, so both ends reach the same answer from the same
    // events.
    let mode_policy = Arc::new(Mutex::new(oyna_protocol::ModePolicy::new()));
    let session_started = Instant::now();
    if access.view_only() {
        tracing::info!(%peer, "viewer is watch-only; input and clipboard are ignored");
    } else if access.control_after() > Instant::now() {
        tracing::info!(%peer, "one-off viewer gets control after the ten-second wait");
    }
    // Opt-in input diagnostics for end-to-end tests. Mouse movement is
    // high-rate, so only every 60th move is logged; clicks, wheel, and keys
    // are always logged.
    let log_input =
        config.log_input || std::env::var("OYNA_LOG_INPUT").is_ok_and(|value| value == "1");
    if log_input {
        tracing::info!(%peer, "input diagnostics enabled for this session");
    }
    let mut mouse_events = 0u64;
    // The UDP path has no TCP wakeup, so it is polled on its own small tick.
    // The sender's uplink thread has already authenticated and de-duplicated
    // the datagram; this task only orders and applies what it hands over.
    let udp_input_task = sender
        .clone()
        .filter(|_| udp_offered.is_some())
        .map(|sender| {
            let input = Arc::clone(&input);
            let pads = Arc::clone(&pads);
            let input_tag = Arc::clone(&input_tag);
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_millis(1));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let mut malformed = 0u64;
                loop {
                    ticker.tick().await;
                    while let Some(payload) = sender.poll_input() {
                        let now = Instant::now();
                        if !access.allows(HostAction::UdpInput, now) {
                            continue;
                        }
                        let Ok(batch) = InputBatch::decode(&payload) else {
                            malformed = malformed.saturating_add(1);
                            if malformed <= 5 {
                                tracing::warn!(%peer, "malformed UDP input batch");
                            }
                            continue;
                        };
                        if let Some(ack) = feed_input_batch(
                            &input,
                            &pads,
                            &input_tag,
                            viewer_id,
                            access,
                            &batch.events,
                            now,
                        ) && sender.input_ack(ack).is_err()
                        {
                            return;
                        }
                    }
                }
            })
        });
    let stats_task = sender.clone().map(|sender| {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));
            interval.tick().await;
            loop {
                interval.tick().await;
                log_sender_stats(&sender, "OYN2 sender stats");
            }
        })
    });
    // Phase 3 plan 03: pad keep-alive expiry and rumble out.
    //
    // Its own task, not the packet loop: a viewer that vanished sends no
    // packets, so a loop-driven expiry would never run and a held button would
    // stay held. Rumble repeats on the same tick, which is what makes a lost
    // datagram cost one repeat rather than a silent motor.
    let pads_task = {
        let pads = Arc::clone(&pads);
        let mode_policy = Arc::clone(&mode_policy);
        let audio_game = Arc::clone(&audio_game);
        let packet_tx = packet_tx.clone();
        let sender = sender.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(crate::gamepad::RUMBLE_REPEAT);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let now = Instant::now();
                let (expired, rumble) = {
                    let mut slots = lock_pads(&pads);
                    let expired = slots.expire(now);
                    let mut rumble = slots.drain_rumble(viewer_id, now);
                    rumble.extend(slots.repeat_rumble(viewer_id, now));
                    (expired, rumble)
                };
                for (_, pad, slot) in expired {
                    tracing::info!(%peer, pad, slot, "pad expired without a keep-alive");
                }
                // Phase 3 plan 02: the ten-second rule. Leaving game mode is
                // the only thing that needs a clock; entering it is immediate.
                let now_ms =
                    u64::try_from(session_started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let left_game = lock_mode(&mode_policy).tick(now_ms);
                if let Some(mode) = left_game {
                    audio_game.store(mode == oyna_protocol::SessionMode::Game, Ordering::Relaxed);
                    tracing::info!(%peer, ?mode, "session mode after both sources left");
                    // `Auto`, not `Manual`: the ten-second rule names no
                    // source, and a `Manual` echo would pin the mode on the
                    // viewer so the next pad could not enter game mode.
                    let confirm = oyna_protocol::SetMode {
                        mode,
                        source: oyna_protocol::ModeSource::Auto,
                    };
                    if packet_tx.send(confirm.packet()).await.is_err() {
                        return;
                    }
                }
                for command in rumble {
                    // UDP first: rumble is realtime and a lost datagram is
                    // repaired by the next repeat. TCP is the fallback for a
                    // viewer whose UDP path is blocked.
                    let sent = sender
                        .as_ref()
                        .is_some_and(|sender| sender.rumble(&command.encode()).is_ok());
                    if !sent && packet_tx.send(command.packet()).await.is_err() {
                        return;
                    }
                }
            }
        })
    };

    // Phase 3 plan 02 M5: the host's own reason to enter game mode.
    //
    // Its own task, not the packet loop: a full-screen game sends no packets of
    // its own, and the answer has to arrive whether or not the viewer is doing
    // anything. The debounce is what keeps a game that flickers out of full
    // screen from flapping the session.
    let game_detect_task = backends.fullscreen.as_ref().map(|source| {
        let source = Arc::clone(source);
        let mode_policy = Arc::clone(&mode_policy);
        let audio_game = Arc::clone(&audio_game);
        let packet_tx = packet_tx.clone();
        tokio::spawn(async move {
            let mut detector = crate::game_detect::FullscreenDetector::new();
            let mut ticker = tokio::time::interval(GAME_DETECT_TICK);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let now_ms =
                    u64::try_from(session_started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let Some(fullscreen) = detector.sample(source.fullscreen(), now_ms) else {
                    continue;
                };
                let mode = if fullscreen {
                    oyna_protocol::SessionMode::Game
                } else {
                    oyna_protocol::SessionMode::Desk
                };
                let changed = lock_mode(&mode_policy).apply(
                    mode,
                    oyna_protocol::ModeSource::HostFullscreen,
                    now_ms,
                );
                tracing::info!(fullscreen, ?mode, "host full-screen state changed");
                if let Some(mode) = changed {
                    audio_game.store(mode == oyna_protocol::SessionMode::Game, Ordering::Relaxed);
                    let confirm = oyna_protocol::SetMode {
                        mode,
                        source: oyna_protocol::ModeSource::HostFullscreen,
                    };
                    if packet_tx.send(confirm.packet()).await.is_err() {
                        return;
                    }
                }
            }
        })
    });

    // Plan 07 M2: one sharp frame after the screen stops, then quiet again.
    //
    // The detector runs on its own timer, not in the packet loop: a still
    // screen sends no packets at all, so a loop-driven detector only ever ran
    // while something else (the viewer's keyframe requests) produced traffic.
    // On a genuinely quiet desktop the last scrolling frame then never reached
    // the viewer (measured 2026-11-03). `force_keyframe` is the same atomic the
    // capture polls, which now also encodes the cached frame on demand.
    let refiner_task = {
        let clock = Arc::clone(&backends.clock);
        let force = Arc::clone(&force_keyframe);
        let encoded = Arc::clone(&last_encoded_us);
        let motion = Arc::clone(&motion_frames);
        let mode_policy = Arc::clone(&mode_policy);
        tokio::spawn(async move {
            let mut refiner = StillRefiner::default();
            let mut ticker = tokio::time::interval(Duration::from_millis(100));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                // Sharp-text refinement is a desk-mode trade: it spends a
                // keyframe on a still screen so text stays crisp. In game mode a
                // keyframe is a latency spike and a game is never still, so the
                // plan turns it off (Phase 3 plan 02 M2).
                refiner.set_enabled(
                    lock_mode(&mode_policy).mode() == oyna_protocol::SessionMode::Desk,
                );
                match refiner.observe(
                    clock.now_us(),
                    encoded.load(Ordering::Relaxed),
                    motion.load(Ordering::Relaxed),
                ) {
                    Some(RefineStep::Start) => {
                        // A keyframe at the *current* rate: the bitrate is
                        // deliberately not touched (the first implementation
                        // changed it and fought ABR, a measured regression).
                        force.store(true, Ordering::Relaxed);
                        tracing::info!(%peer, "refining a still frame");
                    }
                    Some(RefineStep::Finish) | None => {}
                }
            }
        })
    };
    // Plan 07 M6: the viewer locks the pointer when the game takes the mouse,
    // and gives it back when the game does. The host is the only side that can
    // see this, so it reports the change; 100 ms is fast enough to feel
    // immediate and slow enough to cost nothing.
    let mut cursor_tick = tokio::time::interval(CURSOR_CHECK_INTERVAL);
    cursor_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut cursor_captured = false;

    let result = loop {
        let (kind, payload) = tokio::select! {
            () = async {
                match preconnect_deadline {
                    Some(dl) => tokio::time::sleep_until(dl).await,
                    None => std::future::pending().await,
                }
            } => {
                tracing::info!(%peer, "pre-connect session timed out without activation (3.5s); freeing warm encoder");
                break Ok(());
            }
            takeover = async {
                match &mut takeover_rx {
                    Some(rx) => rx.await.ok(),
                    None => std::future::pending().await,
                }
            } => {
                if let Some(msg) = takeover {
                    tracing::info!(%peer, message = %msg, "session taken over (Phase 2 D9)");
                    let notice = protocol::packet(protocol::TYPE_NOTICE, 0, msg.as_bytes());
                    if let Err(error) = packet_tx.send(notice).await {
                        tracing::debug!(?error, "failed to send takeover notice");
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    break Ok(());
                }
                std::future::pending().await
            }
            notice = async {
                match &mut notice_rx {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                if let Some(msg) = notice {
                    let packet = protocol::packet(protocol::TYPE_NOTICE, 0, msg.as_bytes());
                    if let Err(error) = packet_tx.send(packet).await {
                        tracing::debug!(?error, "failed to send session notice");
                    }
                }
                continue;
            }
            _ = cursor_tick.tick() => {
                // A viewer that stops sending mid-drag must not leave a button
                // latched on the host: every later click would arrive as a drag.
                {
                    let mut guard = lock_input(&input);
                    if guard.1.stuck_buttons(Instant::now()) {
                        guard.1.clear_buttons();
                        guard.0.release_all();
                        tracing::warn!(%peer, "released buttons the viewer stopped sending");
                    }
                }
                if let Some(source) = backends.cursor.as_deref()
                    && let Some(state) = source.cursor()
                {
                    let captured = state.captured();
                    if captured != cursor_captured {
                        cursor_captured = captured;
                        let update = oyna_protocol::CursorUpdate {
                            stream_id: 0,
                            shape_id: 0,
                            x: 0,
                            y: 0,
                            visible: state.visible,
                            clipped: state.clipped,
                        };
                        if let Err(error) = packet_tx.send(update.packet()).await {
                            tracing::debug!(?error, "packet_tx.send failed");
                        }
                        if captured {
                            tracing::info!(%peer, "the game took the mouse");
                        } else {
                            tracing::info!(%peer, "the game gave the mouse back");
                        }
                    }
                }
                continue;
            }
            packet = read_packet(&mut read_half) => match packet {
                Ok(packet) => packet,
                Err(error) => break Err(format!("read packet: {error}")),
            }
        };
        if log_input {
            tracing::debug!(%peer, kind, length = payload.len(), "input packet");
        }
        // Plan 16: a display can be unplugged while its stream runs. Checking
        // here, after a packet, never cancels a half-read frame on the wire,
        // and pings make this happen about once a second.
        if !display_streams.is_empty() && last_display_check.elapsed() >= DISPLAY_CHECK_INTERVAL {
            last_display_check = Instant::now();
            match backends.display.displays() {
                Ok(displays) => {
                    let (closes, share) = display_streams.expire(&displays);
                    for close in closes {
                        if let Err(error) = packet_tx.send(close.packet()).await {
                            tracing::debug!(?error, "packet_tx.send failed");
                            break;
                        }
                    }
                    if let Some(share) = share {
                        apply_stream0_share(
                            &mut encoder_target,
                            &mut capture,
                            sender.as_ref(),
                            share,
                        );
                    }
                }
                Err(error) => {
                    // Enumeration can fail transiently (a locked screen, a
                    // permission flash). Silence is right: a failing probe is
                    // not evidence that a display went away.
                    tracing::debug!(%error, "display enumeration failed; keeping streams");
                }
            }
        }
        match kind {
            TYPE_MOUSE => {
                if let Some(event) = MouseEvent::parse(&payload) {
                    mouse_events = mouse_events.wrapping_add(1);
                    if log_input
                        && (event.action != 0
                            || event.buttons != 0
                            || mouse_events.is_multiple_of(60))
                    {
                        tracing::info!(
                            %peer,
                            x = event.x,
                            y = event.y,
                            buttons = event.buttons,
                            action = event.action,
                            scroll_x = event.scroll_x,
                            scroll_y = event.scroll_y,
                            "input: mouse"
                        );
                    }
                    if event.action == 4 {
                        // Pointer-locked gaming path: x/y carry signed pixel
                        // deltas; buttons and wheel are applied atomically.
                        // A local viewer would read the injected movement back
                        // as new pointer-lock input and drive the cursor into a
                        // feedback loop, so require a remote client.
                        if !local_client
                            && access.allows(HostAction::RelativePointerInput, Instant::now())
                        {
                            lock_input(&input).0.relative_pointer(
                                rfb_buttons(event.buttons),
                                event.x.cast_signed(),
                                event.y.cast_signed(),
                                event.scroll_x,
                                event.scroll_y,
                            );
                        }
                    } else if access.allows(HostAction::PointerInput, Instant::now()) {
                        {
                            let mut guard = lock_input(&input);
                            let mask = rfb_buttons(event.buttons);
                            guard.0.pointer(mask, event.x, event.y);
                            guard.1.note_pointer_mask(mask, Instant::now());
                            if event.action == 3
                                && access.allows(HostAction::ScrollInput, Instant::now())
                            {
                                guard.0.scroll(event.scroll_x, event.scroll_y);
                            }
                        }
                    }
                }
            }
            TYPE_KEY => {
                if let Some(event) = KeyEvent::parse(&payload) {
                    if log_input {
                        // The key itself is a secret (it may be a password);
                        // only the fact and the direction are diagnostic.
                        tracing::info!(%peer, down = event.down, "input: key");
                    }
                    if access.allows(HostAction::KeyInput, Instant::now()) {
                        lock_input(&input).0.key(event.down, event.keysym);
                    }
                }
            }
            TYPE_INPUT_SEQ => {
                // The viewer mirrors anything unacknowledged after 40 ms here,
                // carrying the same sequence; the sequencer applies whichever
                // copy arrived first and acknowledges the contiguous run.
                if access.allows(HostAction::InputBatch, Instant::now())
                    && let Ok(batch) = InputBatch::decode(&payload)
                    && let Some(ack) = feed_input_batch(
                        &input,
                        &pads,
                        &input_tag,
                        viewer_id,
                        access,
                        &batch.events,
                        Instant::now(),
                    )
                    && let Some(sender) = sender.as_ref()
                {
                    let _ = sender.input_ack(ack);
                }
            }
            TYPE_GAMEPAD => {
                // The legacy 13-byte message (8-bit triggers, 16-bit buttons).
                // A viewer that speaks `udpInput` version 2 sends kind 5
                // instead; this stays for an older viewer and for the TCP
                // fallback.
                if access.allows(HostAction::GamepadInput, Instant::now())
                    && let Some(event) = GamepadEvent::parse(&payload)
                {
                    if log_input {
                        tracing::debug!(
                            %peer,
                            id = event.id,
                            buttons = event.buttons,
                            lt = event.left_trigger,
                            rt = event.right_trigger,
                            lx = event.left_stick_x,
                            ly = event.left_stick_y,
                            "input: gamepad"
                        );
                    }
                    let state = oyna_protocol::GamepadState {
                        pad: event.id,
                        buttons: u32::from(event.buttons),
                        left_trigger: u16::from(event.left_trigger) * 257,
                        right_trigger: u16::from(event.right_trigger) * 257,
                        left_stick_x: event.left_stick_x,
                        left_stick_y: event.left_stick_y,
                        right_stick_x: event.right_stick_x,
                        right_stick_y: event.right_stick_y,
                    };
                    apply_pad_state(&backends.gamepads, viewer_id, &state, peer);
                }
            }
            TYPE_PAD_ATTACH => {
                if access.allows(HostAction::GamepadInput, Instant::now())
                    && let Ok(attach) = oyna_protocol::PadAttach::decode(&payload)
                {
                    let assign = {
                        let mut pads = lock_pads(&backends.gamepads);
                        pads.attach(
                            viewer_id,
                            attach.pad,
                            attach.kind,
                            &attach.name,
                            Instant::now(),
                        )
                    };
                    tracing::info!(
                        %peer,
                        pad = attach.pad,
                        kind = ?attach.kind,
                        name = %attach.name,
                        slot = assign.slot,
                        reason = ?assign.reason,
                        "pad attached"
                    );
                    if assign.slot == oyna_protocol::gamepad::PAD_SLOT_REFUSED {
                        backends.observer.pad_refused(peer, assign.reason);
                    }
                    if let Err(error) = packet_tx.send(assign.packet()).await {
                        tracing::debug!(?error, "packet_tx.send failed");
                    }
                }
            }
            TYPE_PAD_DETACH => {
                if let Ok(detach) = oyna_protocol::PadDetach::decode(&payload) {
                    let slot = lock_pads(&backends.gamepads).detach(viewer_id, detach.pad);
                    tracing::info!(%peer, pad = detach.pad, ?slot, "pad detached");
                }
            }
            TYPE_TRUST => {
                if let Some(trust) = trust {
                    match trust.runtime.apply_record(&payload) {
                        Ok(Some(event)) => {
                            tracing::info!(?event, %peer, "applied a signed trust record");
                        }
                        Ok(None) => {
                            tracing::debug!(%peer, "trust record applied without a change");
                        }
                        Err(error) => tracing::warn!(%error, %peer, "refused a trust record"),
                    }
                }
            }
            TYPE_APPROVAL => {
                if let Some(hub) = trust.and_then(|trust| trust.approvals.as_ref()) {
                    match hub.submit(&payload) {
                        Ok(event) => {
                            tracing::info!(?event, %peer, "a trusted device approved one-off access");
                        }
                        Err(error) => tracing::warn!(%error, %peer, "refused an approval"),
                    }
                }
            }
            TYPE_CONTROL => {
                if let Some(event) = ControlEvent::parse(&payload) {
                    let now = Instant::now();
                    match event.command {
                        CONTROL_REQUEST_CAPABILITIES
                            if access.allows(HostAction::ReadCapabilities, now) =>
                        {
                            if let Err(error) = packet_tx.send(capabilities.packet()).await {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        CONTROL_AUDIO if access.allows(HostAction::AudioControl, now) => {
                            let mode = AudioMode::from_control(event.value, opus_offered);
                            let previous = audio_mode.swap(mode as u8, Ordering::Relaxed);
                            if previous != mode as u8 {
                                let route = match (mode, sender.is_some()) {
                                    (AudioMode::Opus, true) => " over OYN2 UDP",
                                    (AudioMode::Opus, false) => " over TCP",
                                    _ => "",
                                };
                                tracing::info!(
                                    value = event.value,
                                    "client audio: {}{route}",
                                    mode.name()
                                );
                                // Plan 18 SC4 / Phase 2 D5: mute laptop speakers when casting audio,
                                // restore when client turns audio off.
                                if mode == AudioMode::Off {
                                    speaker_mute_guard = None;
                                } else if speaker_mute_enabled
                                    && speaker_mute_guard.is_none()
                                    && let Some(muter) = backends.audio_mute.as_ref()
                                {
                                    match muter.mute() {
                                        Ok(guard) => speaker_mute_guard = Some(guard),
                                        Err(error) => {
                                            tracing::warn!(%error, "failed to mute host audio output");
                                        }
                                    }
                                }
                            }
                        }
                        CONTROL_CLIPBOARD_READ if access.allows(HostAction::ClipboardRead, now) => {
                            let text = backends.clipboard.read_text().unwrap_or_default();
                            tracing::info!(bytes = text.len(), "clipboard read");
                            if let Err(error) =
                                packet_tx.send(protocol::clipboard_packet(&text)).await
                            {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        // Plan 16: until MD3 sends a dedicated focus message,
                        // the existing display selection is the focus signal.
                        // No new protocol bytes.
                        CONTROL_SELECT_DISPLAY if access.allows(HostAction::SelectDisplay, now) => {
                            if let Some(share) = display_streams.focus_display(event.value) {
                                tracing::info!(
                                    display_id = event.value,
                                    "viewer focused a display stream"
                                );
                                apply_stream0_share(
                                    &mut encoder_target,
                                    &mut capture,
                                    sender.as_ref(),
                                    share,
                                );
                            }
                        }
                        oyna_protocol::CONTROL_PAUSE => {
                            let is_paused = event.value != 0;
                            paused.store(is_paused, Ordering::Relaxed);
                            tracing::info!(%peer, is_paused, "session pause toggled");
                            if !is_paused {
                                force_keyframe.store(true, Ordering::Relaxed);
                            }
                        }
                        oyna_protocol::CONTROL_FALLBACK_TCP => {
                            tracing::info!(%peer, "viewer requested TCP video fallback (Phase 2 D7)");
                            sink.enable_tcp_fallback();
                            force_keyframe.store(true, Ordering::Relaxed);
                        }
                        oyna_protocol::CONTROL_ACTIVATE => {
                            tracing::info!(%peer, "pre-connected viewer activated session (Phase 2 D8)");
                            preconnect_deadline = None;
                            paused.store(false, Ordering::Release);
                            sink.flush_warm_keyframe();
                            force_keyframe.store(true, Ordering::Relaxed);
                            if let Some(c) = capture.as_deref_mut() {
                                c.request_keyframe();
                            }
                        }
                        oyna_protocol::CONTROL_SET_MODE => {
                            // Phase 3 plan 02: either side may send this. The
                            // host applies the same rule table as the viewer
                            // and confirms with the same command, so both
                            // switch on the same frame boundary.
                            if let Some(command) = oyna_protocol::SetMode::from_control(&event) {
                                let now_ms = u64::try_from(session_started.elapsed().as_millis())
                                    .unwrap_or(u64::MAX);
                                let (changed, pinned) = {
                                    let mut policy = lock_mode(&mode_policy);
                                    (
                                        policy.apply(command.mode, command.source, now_ms),
                                        policy.pinned(),
                                    )
                                };
                                tracing::info!(
                                    %peer,
                                    mode = ?command.mode,
                                    source = ?command.source,
                                    pinned,
                                    "session mode"
                                );
                                if let Some(mode) = changed {
                                    audio_game.store(
                                        mode == oyna_protocol::SessionMode::Game,
                                        Ordering::Relaxed,
                                    );
                                    let confirm = oyna_protocol::SetMode {
                                        mode,
                                        source: command.source,
                                    };
                                    if let Err(error) = packet_tx.send(confirm.packet()).await {
                                        tracing::debug!(?error, "packet_tx.send failed");
                                    }
                                }
                            }
                        }
                        oyna_protocol::CONTROL_SET_DISPLAY => {
                            // Plan 08 M1: the screen showing the session. The
                            // viewer is the only side that knows it, and it
                            // re-sends when the window moves screens.
                            if let Some(command) = oyna_protocol::SetDisplay::from_control(&event) {
                                let changed = display_policy.set_viewer(command.display);
                                tracing::info!(
                                    %peer,
                                    max_hz = command.display.max_hz,
                                    vrr = command.display.vrr,
                                    vrr_min_hz = command.display.vrr_min_hz,
                                    fps_cap = display_policy.fps_cap(),
                                    "viewer screen"
                                );
                                if let Some(fps) = changed {
                                    let fps = crate::control::set_fps(
                                        fps,
                                        capture.as_deref_mut(),
                                        &mut encoder_target,
                                    );
                                    tracing::info!(
                                        fps,
                                        "the viewer's screen changed the frame rate; the encoder will reconfigure"
                                    );
                                }
                            }
                        }
                        oyna_protocol::CONTROL_SPEAKER_MUTE => {
                            let should_mute = event.value != 0;
                            speaker_mute_enabled = should_mute;
                            tracing::info!(%peer, should_mute, "session speaker mute toggled");
                            if !should_mute {
                                speaker_mute_guard = None;
                            } else if audio_mode.load(Ordering::Relaxed) != AudioMode::Off as u8
                                && speaker_mute_guard.is_none()
                                && let Some(muter) = backends.audio_mute.as_ref()
                            {
                                match muter.mute() {
                                    Ok(guard) => speaker_mute_guard = Some(guard),
                                    Err(error) => {
                                        tracing::warn!(%error, "failed to mute host audio output");
                                    }
                                }
                            }
                        }
                        command => {
                            // The three controls that retarget the encoder are
                            // applied per command, so each one's row in the
                            // permission table is the gate.
                            let action = match command {
                                CONTROL_REQUEST_KEYFRAME => Some(HostAction::RequestKeyframe),
                                CONTROL_SET_BITRATE => Some(HostAction::SetBitrate),
                                CONTROL_SET_FPS => Some(HostAction::SetFps),
                                _ => None,
                            };
                            if action.is_some_and(|action| access.allows(action, now)) {
                                handle_control(
                                    event,
                                    capture.as_deref_mut(),
                                    &mut encoder_target,
                                    sender.as_ref(),
                                    ControlLimits {
                                        fps: config.fps,
                                        bitrate_kbps: config.bitrate_kbps,
                                    },
                                );
                            }
                        }
                    }
                }
            }
            TYPE_TOUCH => {
                if let Ok(event) = oyna_protocol::TouchEvent::decode(&payload) {
                    if log_input {
                        tracing::debug!(
                            %peer,
                            touch_id = event.touch_id,
                            x = event.x,
                            y = event.y,
                            action = event.action,
                            "input: touch"
                        );
                    }
                    if access.allows(HostAction::PointerInput, Instant::now()) {
                        lock_input(&input).0.touch(&event);
                    }
                }
            }
            TYPE_PEN => {
                if let Ok(event) = oyna_protocol::PenEvent::decode(&payload) {
                    if log_input {
                        tracing::debug!(
                            %peer,
                            x = event.x,
                            y = event.y,
                            pressure = event.pressure,
                            action = event.action,
                            "input: pen"
                        );
                    }
                    if access.allows(HostAction::PointerInput, Instant::now()) {
                        lock_input(&input).0.pen(&event);
                    }
                }
            }
            TYPE_FILE_OFFER | TYPE_FILE_DATA | TYPE_FILE_CANCEL => {
                let now = Instant::now();
                let mut allowed = access.allows(HostAction::FileTransfer, now);
                let mut declined_by_person = false;
                // Plan 13 rule 7: a visitor's first offer asks the person,
                // once per transfer. The table says "may ask"; this is the
                // human gate that names every file and marks risky types.
                if allowed
                    && access.one_off()
                    && kind == TYPE_FILE_OFFER
                    && !visitor_files_ok
                    && let Ok(offer) = oyna_protocol::files::FileOffer::decode(&payload)
                {
                    let prompts: Vec<FilePrompt> = offer
                        .files
                        .iter()
                        .map(|file| FilePrompt {
                            name: file.name.clone(),
                            size: file.size,
                            risk: oyna_protocol::files::classify(&file.name),
                        })
                        .collect();
                    allowed = backends.prompter.confirm_files(peer, &prompts).await;
                    declined_by_person = !allowed;
                    visitor_files_ok = allowed;
                    tracing::info!(
                        %peer,
                        files = prompts.len(),
                        allowed,
                        "visitor file transfer"
                    );
                }
                let packets = if declined_by_person {
                    // The person said no to this transfer (not to the device):
                    // answer `declined`, which the viewer reports as such.
                    decline(kind, &payload)
                } else {
                    match files.as_mut() {
                        Some(session) => session.handle(kind, &payload, allowed),
                        None => refusal(kind, &payload),
                    }
                };
                if kind == TYPE_FILE_CANCEL
                    || packets
                        .iter()
                        .any(|packet| packet.kind == PacketType::FileDone)
                {
                    // The next transfer asks again.
                    visitor_files_ok = false;
                }
                for packet in packets {
                    match packet.kind {
                        PacketType::FileReply => {
                            if let Ok(reply) = protocol::FileReply::decode(&packet.payload) {
                                tracing::info!(
                                    %peer,
                                    transfer = reply.transfer_id,
                                    status = reply.status,
                                    credit = reply.credit,
                                    "file offer answered"
                                );
                            }
                        }
                        PacketType::FileDone => {
                            if let Ok(done) = protocol::FileDone::decode(&packet.payload) {
                                let names = files
                                    .as_ref()
                                    .map(|session| session.saved_names().to_vec())
                                    .unwrap_or_default();
                                // Transfer id, status and counts only: names
                                // never reach a log line (plan 06 security
                                // checklist), but the observer is in-process.
                                tracing::info!(
                                    %peer,
                                    transfer = done.transfer_id,
                                    status = done.status,
                                    saved = done.saved_count,
                                    "file transfer finished"
                                );
                                backends
                                    .observer
                                    .files_received(peer, done.saved_count, &names);
                            }
                        }
                        PacketType::FileCancel => {
                            tracing::warn!(%peer, "file transfer cancelled");
                        }
                        _ => {}
                    }
                    if packet_tx.send(packet.frame()).await.is_err() {
                        break;
                    }
                }
            }
            TYPE_STREAM_OPEN => {
                // Plan 16 MD2. A malformed request still gets an answer: the
                // viewer must not be left waiting for a stream that will never
                // start. A stream id the decoder refuses is echoed back so the
                // refusal is about the stream the viewer asked for.
                let outcome = match StreamOpen::decode(&payload) {
                    Ok(request)
                        if multi_offered.is_some()
                            && access.allows(HostAction::OpenDisplayStream, Instant::now()) =>
                    {
                        match keys.streams {
                            Some(secrets) => display_streams.open(
                                request,
                                &StreamContext {
                                    config,
                                    display: backends.display.as_ref(),
                                    write_tx: &packet_tx,
                                    peer_ip: peer.ip(),
                                    secrets,
                                    epoch_us: Arc::clone(&epoch_us),
                                },
                            ),
                            // `multiDisplay` is only offered with real secrets,
                            // so this is unreachable; refusing is still the safe
                            // read.
                            None => crate::streams::refused(request.stream_id),
                        }
                    }
                    Ok(request) => {
                        let status = if multi_offered.is_none() {
                            "this session has no multiDisplay capability"
                        } else {
                            "the viewer may not control this host"
                        };
                        tracing::warn!(
                            stream = request.stream_id,
                            status,
                            "refusing a display stream"
                        );
                        crate::streams::refused(request.stream_id)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "malformed streamOpen");
                        crate::streams::refused(payload.first().copied().unwrap_or(0))
                    }
                };
                if let Err(error) = packet_tx.send(outcome.ack.packet()).await {
                    tracing::debug!(?error, "packet_tx.send failed");
                }
                if let Some(share) = outcome.stream0 {
                    apply_stream0_share(&mut encoder_target, &mut capture, sender.as_ref(), share);
                }
            }
            TYPE_STREAM_CLOSE if access.allows(HostAction::CloseDisplayStream, Instant::now()) => {
                match StreamClose::decode(&payload) {
                    Ok(close) => {
                        if let Some(share) = display_streams.close(close.stream_id) {
                            apply_stream0_share(
                                &mut encoder_target,
                                &mut capture,
                                sender.as_ref(),
                                share,
                            );
                        }
                    }
                    Err(error) => tracing::warn!(%error, "malformed streamClose"),
                }
            }
            TYPE_CLIPBOARD if access.allows(HostAction::ClipboardWrite, Instant::now()) => {
                if payload.len() <= protocol::CLIPBOARD_LIMIT {
                    match String::from_utf8(payload) {
                        Ok(text) => {
                            if backends.clipboard.write_text(&text) {
                                tracing::info!(bytes = text.len(), "clipboard updated");
                            } else {
                                tracing::warn!("clipboard update failed");
                                if let Err(error) = packet_tx
                                    .send(protocol::notice_packet(
                                        "Could not update the host clipboard",
                                    ))
                                    .await
                                {
                                    tracing::debug!(?error, "packet_tx.send failed");
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "clipboard payload is not UTF-8");
                        }
                    }
                }
            }
            TYPE_PING => {
                let client_send = read_u64(&payload, 0).unwrap_or(0);
                let recv = backends.clock.now_us();
                if let Err(error) = packet_tx.try_send(protocol::pong_packet(
                    client_send,
                    recv,
                    backends.clock.now_us(),
                )) {
                    tracing::debug!(?error, "packet_tx.try_send failed");
                }
            }
            TYPE_NACK => {
                if let (Some(sender), Some(event)) = (&sender, NackEvent::parse(&payload))
                    && let Err(error) = sender.nack(NackRequest {
                        frame_id: event.frame_id,
                        pts_us: 0,
                        fec_group_id: event.group_id,
                        indices: event.indices,
                    })
                {
                    tracing::debug!(?error, "sender.nack failed");
                }
            }
            TYPE_FEEDBACK => {
                if let (Some(sender), Some(event)) = (&sender, FeedbackEvent::parse(&payload)) {
                    tracing::debug!(
                        received = event.received_packets,
                        lost = event.lost_packets,
                        nacks = event.nack_requests,
                        recovered = event.fec_recovered_packets,
                        rtt_ms = event.rtt_ms,
                        gap_p95_ms = event.arrival_gap_p95_ms,
                        decode_queue = event.decode_queue,
                        playout_queue = event.playout_queue,
                        delay_gradient_us = event.delay_gradient_us,
                        "receiver report"
                    );
                    let report = ReceiverReport {
                        received_packets: event.received_packets,
                        lost_packets: event.lost_packets,
                        nack_requests: event.nack_requests,
                        fec_recovered_packets: event.fec_recovered_packets,
                        rtt_ms: event.rtt_ms,
                        arrival_gap_p95_ms: event.arrival_gap_p95_ms,
                        decode_queue: event.decode_queue,
                        playout_queue: event.playout_queue,
                        delay_gradient_us: event.delay_gradient_us,
                    };
                    if let Some(frames) =
                        audio_redundancy.update(event.received_packets, event.lost_packets)
                    {
                        tracing::info!(frames, "audio redundancy follows the reported loss");
                        if let Err(error) = sender.set_audio_redundancy(frames) {
                            tracing::warn!(?error, "could not change the audio redundancy");
                        }
                    }
                    match sender.feedback(report) {
                        Ok(decision) if decision.changed => {
                            // Plan 16: with extra display streams open, stream
                            // 0's share is a ceiling the ABR may go under but
                            // not over. The controller's own set_bitrate has
                            // already run, so latch the clamped value too.
                            let ceiling = display_streams
                                .stream0_share()
                                .map_or(u32::MAX, |share| share.bitrate_bps);
                            let clamped_bps = decision.target_bitrate_bps.min(ceiling);
                            if clamped_bps != decision.target_bitrate_bps
                                && let Err(error) = sender.set_bitrate(clamped_bps)
                            {
                                tracing::warn!(?error, "could not clamp the ABR bitrate");
                            }
                            let width = scaled_dimension(target_width, decision.resolution_percent);
                            let height =
                                scaled_dimension(target_height, decision.resolution_percent);
                            // The sender applies parity itself. Only a new
                            // bitrate or size needs the encoder, and its
                            // restart sends the IDR; a parity-only change must
                            // not.
                            let changed = encoder_target.store(width, height, clamped_bps);
                            if changed {
                                if let Some(handle) = capture.as_deref_mut() {
                                    handle.reconfigure(CaptureTarget {
                                        width,
                                        height,
                                        bitrate_bps: clamped_bps,
                                    });
                                }
                                tracing::info!(
                                    width,
                                    height,
                                    bitrate_bps = clamped_bps,
                                    parity = decision.fec_parity_shards,
                                    resolution_percent = decision.resolution_percent,
                                    reason = ?decision.reason,
                                    trigger = ?decision.trigger,
                                    loss_per_mille = decision.loss_per_mille,
                                    nack_per_mille = decision.nack_per_mille,
                                    rtt_ms = event.rtt_ms,
                                    rtt_floor_ms = decision.rtt_floor_ms,
                                    gap_p95_ms = event.arrival_gap_p95_ms,
                                    received = event.received_packets,
                                    "ABR reconfiguring the encoder"
                                );
                            } else {
                                tracing::debug!(
                                    parity = decision.fec_parity_shards,
                                    reason = ?decision.reason,
                                    "ABR changed FEC parity only"
                                );
                            }
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(?error, "ABR feedback rejected"),
                    }
                }
            }
            _ => {}
        }
    };

    refiner_task.abort();
    if let Some(task) = stats_task {
        task.abort();
    }
    if let Some(sender) = &sender {
        log_sender_stats(sender, "OYN2 sender stats at session end");
    }
    // Plan 16: every extra pipeline stops with the session.
    display_streams.stop_all();
    if let Some(handle) = capture.as_mut() {
        handle.stop();
    }
    audio_mode.store(AudioMode::Off as u8, Ordering::Relaxed);
    audio_stop.store(true, Ordering::Relaxed);
    if let Some(audio) = audio_capture {
        audio.stop();
    }
    if let Some(mut guard) = speaker_mute_guard.take() {
        guard.restore();
    }
    // A transfer that was still running when the session ended: delete the
    // partial file now, and again through the sink's `Drop` if this is skipped.
    if let Some(files) = files.as_mut() {
        files.abort();
    }
    if let Some(task) = udp_input_task {
        task.abort();
    }
    pads_task.abort();
    if let Some(task) = game_detect_task {
        task.abort();
    }
    // A viewer that leaves must not leave a pad plugged in: the game would see
    // a controller that is no longer there.
    let freed = lock_pads(&pads).detach_viewer(viewer_id);
    if !freed.is_empty() {
        tracing::info!(%peer, ?freed, "released this viewer's pads");
    }
    lock_input(&input).0.release_all();
    writer.abort();
    result
}

/// Latch the shared link budget on stream 0.
///
/// Stream 0 is the session's own pipeline: its encoder and sender live in this
/// module, not in [`SessionStreams`], so the manager hands its share back and
/// the session loop applies it here. A bitrate change asks the encoder for an
/// IDR (the capture backend does that), which a new or closed window wants
/// anyway.
fn apply_stream0_share(
    target: &mut EncoderTarget,
    capture: &mut Option<Box<dyn CaptureHandle>>,
    sender: Option<&Arc<ThreadedSender>>,
    share: Share,
) {
    if target.bitrate_bps() != share.bitrate_bps {
        target.store_bitrate(share.bitrate_bps);
        if let Some(sender) = sender
            && let Err(error) = sender.set_bitrate(share.bitrate_bps)
        {
            tracing::warn!(?error, "could not latch stream 0's budget share");
        }
        if let Some(handle) = capture.as_deref_mut() {
            handle.set_bitrate_bps(share.bitrate_bps);
        }
        tracing::info!(
            bitrate_bps = share.bitrate_bps,
            "stream 0 re-budgeted for extra display streams"
        );
    }
    if target.fps() != share.fps {
        target.store_fps(share.fps);
        if let Some(handle) = capture.as_deref_mut() {
            handle.set_fps(share.fps);
        }
        tracing::info!(fps = share.fps, "stream 0 frame rate re-budgeted");
    }
}

/// What `multiDisplay` this session may advertise, if any (plan 16 MD2).
///
/// Three things must all hold: the backend can run a pipeline per display, the
/// session has per-stream exporter keys (a plain TCP or legacy pinned session
/// does not), and the viewer may control the host — opening a display is a
/// control action. A single-display host advertises nothing, so the viewer's
/// picker never offers a display that would be refused.
pub(crate) fn multi_display_offer(
    display: &dyn DisplaySource,
    authenticated: bool,
    access: ViewerAccess,
) -> Option<MultiDisplayCapability> {
    if !authenticated
        || !access.may_eventually_allow(HostAction::OpenDisplayStream)
        || !display.supports_multi_display()
    {
        return None;
    }
    let displays = display.displays().ok()?;
    (displays.len() > 1).then(MultiDisplayCapability::current)
}

/// The `wake` interfaces a session may advertise.///
/// Plan 17 WK2: only a mutually authenticated device session sees hardware
/// addresses. A one-off visitor, a pinned-code client and an unauthenticated
/// TCP viewer get `None` even when the platform can enumerate interfaces, so a
/// stranger's scan never learns the MAC address of the machine it connects to.
pub(crate) fn wake_interfaces(
    trusted: bool,
    source: Option<&dyn crate::backend::WakeSource>,
) -> Option<Vec<oyna_protocol::WakeInterface>> {
    if !trusted {
        return None;
    }
    let interfaces = source.map(crate::backend::WakeSource::interfaces)?;
    (!interfaces.is_empty()).then_some(interfaces)
}

fn log_sender_stats(sender: &ThreadedSender, message: &'static str) {
    let stats = sender.stats();
    tracing::info!(
        frames_sent = stats.frames_sent,
        packets_sent = stats.packets_sent,
        bytes_sent = stats.bytes_sent,
        dropped_frames = stats.dropped_frames,
        dropped_packets = stats.dropped_packets,
        retransmits = stats.retransmits,
        send_errors = stats.send_errors,
        uplink_nacks = stats.uplink_nacks,
        "{message}"
    );
}

/// Queues one hello acknowledgement for the session writer.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_ack(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
) {
    send_ack_with_nonce(
        tx,
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        None,
    )
    .await;
}

/// [`send_ack`] with the optional per-session media nonce.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_ack_with_nonce(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
    session_nonce: Option<&[u8; oyna_transport::SESSION_NONCE_LEN]>,
) {
    let packet = protocol::hello_ack_with_nonce(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        session_nonce,
    );
    if let Err(error) = tx.send(packet).await {
        tracing::debug!(?error, "tx.send failed");
    }
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

/// Locks the shared input sink and sequencer.
///
/// A poisoned lock means another input path panicked while holding it; the
/// session is already lost at that point, so recovering the guard is right:
/// the caller still gets to release held keys on the way out.
fn lock_input(
    input: &SharedInput,
) -> std::sync::MutexGuard<'_, (Box<dyn crate::InputSink>, InputPipeline)> {
    input
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Locks this session's Desk/Game rule table.
fn lock_mode(
    policy: &Arc<Mutex<oyna_protocol::ModePolicy>>,
) -> std::sync::MutexGuard<'_, oyna_protocol::ModePolicy> {
    policy
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Locks the host-wide pad slot map.
///
/// A poisoned lock means another session panicked while holding it; the pads
/// are still worth releasing, so the guard is recovered rather than dropped.
fn lock_pads(pads: &SharedPads) -> std::sync::MutexGuard<'_, PadSlots> {
    pads.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The permission one sequenced event needs.
///
/// A batch is one message but many actions, so the table is consulted per
/// event: that is what lets a controller-only guest send pad snapshots in a
/// batch without also being able to send a click.
const fn event_action(event: InputEvent) -> HostAction {
    match event {
        InputEvent::Pointer { .. } | InputEvent::Button { .. } => HostAction::PointerInput,
        InputEvent::Relative { .. } => HostAction::RelativePointerInput,
        InputEvent::Scroll { .. } => HostAction::ScrollInput,
        InputEvent::Key { .. } => HostAction::KeyInput,
        InputEvent::Gamepad { .. } => HostAction::GamepadInput,
    }
}

/// Applies one pad snapshot, logging the first time a pad is unknown.
///
/// An unknown pad means the viewer sent a snapshot before its `PAD_ATTACH`
/// arrived, or after the host expired it. The viewer re-attaches on its next
/// keep-alive, so this is a debug line, not an error.
fn apply_pad_state(
    pads: &SharedPads,
    viewer_id: u64,
    state: &oyna_protocol::GamepadState,
    peer: std::net::SocketAddr,
) {
    if !lock_pads(pads).update(viewer_id, state, Instant::now()) {
        tracing::debug!(%peer, pad = state.pad, "gamepad snapshot for an unattached pad");
    }
}

/// Feeds one decoded batch through the sequencer, applying what is ready.
///
/// Returns the sequence to acknowledge when the 5 ms window allows it.
///
/// Every event is checked against the permission table as it is applied, not
/// when the batch arrives: a controller-only guest may send batches (its pad
/// snapshots travel in them) but a pointer or key event inside one is dropped.
/// The sequencer still advances through the dropped event, so the sequence
/// stays contiguous and the guest's pads keep working.
pub(crate) fn feed_input_batch(
    input: &SharedInput,
    pads: &SharedPads,
    input_tag: &crate::input_tag::InputTag,
    viewer_id: u64,
    access: ViewerAccess,
    events: &[(u32, InputEvent)],
    now: Instant,
) -> Option<u32> {
    let mut guard = lock_input(input);
    let (sink, pipeline) = &mut *guard;
    let applied = pipeline.accept(events, now);
    if applied.released {
        sink.release_all();
    }
    // Only a pointer event can move or release a button, so only a pointer
    // event keeps the stuck-button watchdog from firing.
    if applied.events.iter().any(|event| {
        matches!(
            event,
            InputEvent::Pointer { .. } | InputEvent::Button { .. } | InputEvent::Relative { .. }
        )
    }) {
        pipeline.note_pointer(now);
    }
    // Pad snapshots are collected here and applied after the input lock is
    // released: the slot map is host-wide and must never be taken inside a
    // per-session lock.
    // Tag before applying: a frame captured from here on contains this input,
    // and the viewer measures from the moment it sent it.
    if let Some(seq) = applied.highest_seq {
        input_tag.note(seq);
    }
    let mut snapshots = Vec::new();
    for event in applied.events {
        if !access.allows(event_action(event), now) {
            continue;
        }

        if let Some(state) = pipeline.apply(&mut **sink, event) {
            snapshots.push(state);
        }
    }
    let ack = pipeline.ack_due(now);
    drop(guard);
    if !snapshots.is_empty() {
        let mut slots = lock_pads(pads);
        for state in snapshots {
            if !slots.update(viewer_id, &state, now) {
                tracing::debug!(pad = state.pad, "gamepad snapshot for an unattached pad");
            }
        }
    }
    ack
}
