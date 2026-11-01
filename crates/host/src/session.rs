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
    CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES, ControlEvent, FeedbackEvent,
    GamepadEvent, HEADER_SIZE, Hello, KeyEvent, MouseEvent, NackEvent, PacketType, TYPE_APPROVAL,
    TYPE_APPROVAL_REQUEST, TYPE_CLIPBOARD, TYPE_CONTROL, TYPE_FEEDBACK, TYPE_FILE_CANCEL,
    TYPE_FILE_DATA, TYPE_FILE_OFFER, TYPE_GAMEPAD, TYPE_HELLO, TYPE_KEY, TYPE_MOUSE, TYPE_NACK,
    TYPE_PING, TYPE_TRUST,
};
use oyna_transport::codec::{self, ClientRequest};
use oyna_transport::{
    MAX_DATAGRAM_SIZE, NackRequest, ReceiverReport, SenderConfig, ThreadedSender, UPLINK_NACK,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::backend::{
    AudioConfig, AudioOutput, Backends, CaptureConfig, CaptureHandle, CaptureTarget,
    DEFAULT_AUDIO_BITRATE_BPS, EncodedFrame, FrameSink,
};
use crate::capabilities::Capabilities;
use crate::control::{ControlLimits, EncoderTarget, handle_control, rfb_buttons, scaled_dimension};
use crate::engine::EngineConfig;
use crate::files::{SessionFiles, refusal};
use crate::parameter_sets::{ParameterSetCache, ensure_parameter_sets};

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
}

impl MediaSink {
    pub(crate) fn new(
        sender: Option<Arc<ThreadedSender>>,
        write_tx: mpsc::Sender<Vec<u8>>,
        codec: u8,
        force_keyframe: Arc<AtomicBool>,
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
        }
    }

    /// Opens the timing gate. Call only once the ACK is queued ahead of every
    /// timing and video packet.
    pub(crate) fn arm(&self) {
        self.ready.store(true, Ordering::Release);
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
        let augmented =
            ensure_parameter_sets(&self.parameter_sets, frame.data, frame.keyframe, self.codec);
        let data = augmented.as_deref().unwrap_or(frame.data);
        let pts_u32 = u32::try_from(frame.pts_us).unwrap_or(0);
        if let Some(sender) = &self.sender {
            self.note_sender_drops();
            if let Err(error) = sender.send_frame(data, pts_u32, frame.keyframe) {
                tracing::debug!(?error, "OYN2 sender queue rejected a frame");
            }
            self.note_sender_drops();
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
    let local_client =
        peer.ip().is_loopback() || oyna_bonjour_discovery::get_local_ip_set().contains(&peer.ip());
    if local_client {
        tracing::warn!(
            %peer,
            "local loopback client: relative mouse injection is disabled to prevent cursor feedback"
        );
    }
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

    let (kind, payload) = read_packet(&mut read_half)
        .await
        .map_err(|error| format!("read hello: {error}"))?;
    if kind != TYPE_HELLO {
        return Err(format!("expected hello, got packet type {kind}"));
    }
    let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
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
        "client hello"
    );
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
    let chosen = codec::select(
        ClientRequest {
            desired_wire: hello.codec,
            mask: hello.codec_mask,
        },
        host_codecs,
    );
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

    let display = backends.display.display(config.monitor)?;
    let width = display.width & !1;
    let height = display.height & !1;
    let target_width = u32::from(hello.width).clamp(320, width) & !1;
    let target_height = u32::from(hello.height).clamp(180, height) & !1;
    let fps = u32::from(hello.fps.max(1))
        .min(config.fps.max(1))
        .clamp(1, 240);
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
    } else {
        0
    };
    // Only advertise the nonce when a sender exists to use it.
    let session_nonce = session_nonce.filter(|_| sender.is_some());
    if session_nonce.is_some() {
        tracing::info!(%peer, "OYN2 media sealed with a per-session key");
    }
    let force_keyframe = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(MediaSink::new(
        sender.clone(),
        packet_tx.clone(),
        codec,
        Arc::clone(&force_keyframe),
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
    // Signed introductions and revocations go right after the ack, before any
    // video. Receiving never needs an unlock; sending does, which is why a
    // failure is non-fatal for the session.
    if let Some(trust) = trust {
        match trust.runtime.records_for(&trust.peer_key) {
            Ok(records) => {
                tracing::info!(count = records.len(), %peer, "sending signed trust records");
                for record in records {
                    if packet_tx
                        .send(protocol::packet(TYPE_TRUST, 0, &record))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            Err(error) => tracing::warn!(%error, %peer, "could not build trust records"),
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
    // The ACK is now queued ahead of every timing/video packet. Arm the gate
    // before capture starts so no early encoded frame can precede the ACK.
    sink.arm();
    // Control 21 picks off / PCM / Opus; audio starts off.
    let audio_mode = Arc::new(AtomicU8::new(AudioMode::Off as u8));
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
    // Incoming files: one sink per session, opened before the capabilities are
    // sent so a destination this Mac cannot use is advertised as "no files"
    // rather than failing halfway through a transfer.
    let mut files = if access.files_allowed(Instant::now()) {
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
    let capabilities = Capabilities::new(
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        audio_available,
        opus_offered,
        backends.display.display_name(),
    )
    .with_files(files.as_ref().map(SessionFiles::capability))
    .with_wake(wake_interfaces(trust.is_some(), backends.wake.as_deref()))
    .with_adv_key(trust.is_some());
    if let Err(error) = packet_tx.send(capabilities.packet()).await {
        tracing::debug!(?error, "packet_tx.send failed");
    }

    let mut capture: Option<Box<dyn CaptureHandle>> = match backends.display.open(
        CaptureConfig {
            display_index: config.monitor,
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
            force_keyframe,
        },
        sink,
    ) {
        Ok(handle) => Some(handle),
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
        "streaming"
    );

    let mut encoder_target =
        EncoderTarget::new(target_width, target_height, target_bitrate_bps, fps);
    let mut input = backends.input.open(width, height);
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

    let result = loop {
        let (kind, payload) = match read_packet(&mut read_half).await {
            Ok(packet) => packet,
            Err(error) => break Err(format!("read packet: {error}")),
        };
        let control = access.control_allowed(Instant::now());
        if log_input {
            tracing::debug!(%peer, kind, length = payload.len(), "input packet");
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
                        if !local_client && control {
                            input.relative_pointer(
                                rfb_buttons(event.buttons),
                                event.x.cast_signed(),
                                event.y.cast_signed(),
                                event.scroll_x,
                                event.scroll_y,
                            );
                        }
                    } else if control {
                        input.pointer(rfb_buttons(event.buttons), event.x, event.y);
                        if event.action == 3 {
                            input.scroll(event.scroll_x, event.scroll_y);
                        }
                    }
                }
            }
            TYPE_KEY => {
                if let Some(event) = KeyEvent::parse(&payload) {
                    if log_input {
                        tracing::info!(
                            %peer,
                            down = event.down,
                            keysym = %format!("0x{:04x}", event.keysym),
                            "input: key"
                        );
                    }
                    if control {
                        input.key(event.down, event.keysym);
                    }
                }
            }
            TYPE_GAMEPAD if control => {
                if let Some(event) = GamepadEvent::parse(&payload)
                    && log_input
                {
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
                    match event.command {
                        CONTROL_REQUEST_CAPABILITIES => {
                            if let Err(error) = packet_tx.send(capabilities.packet()).await {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        CONTROL_AUDIO => {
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
                            }
                        }
                        CONTROL_CLIPBOARD_READ if control => {
                            let text = backends.clipboard.read_text().unwrap_or_default();
                            tracing::info!(bytes = text.len(), "clipboard read");
                            if let Err(error) =
                                packet_tx.send(protocol::clipboard_packet(&text)).await
                            {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        _ => handle_control(
                            event,
                            capture.as_deref_mut(),
                            &mut encoder_target,
                            sender.as_ref(),
                            ControlLimits {
                                fps: config.fps,
                                bitrate_kbps: config.bitrate_kbps,
                            },
                        ),
                    }
                }
            }
            TYPE_FILE_OFFER | TYPE_FILE_DATA | TYPE_FILE_CANCEL => {
                let allowed = access.files_allowed(Instant::now());
                let packets = match files.as_mut() {
                    Some(session) => session.handle(kind, &payload, allowed),
                    None => refusal(kind, &payload),
                };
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
            TYPE_CLIPBOARD if control => {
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
                    };
                    match sender.feedback(report) {
                        Ok(decision) if decision.changed => {
                            let width = scaled_dimension(target_width, decision.resolution_percent);
                            let height =
                                scaled_dimension(target_height, decision.resolution_percent);
                            // The sender applies parity itself. Only a new
                            // bitrate or size needs the encoder, and its
                            // restart sends the IDR; a parity-only change must
                            // not.
                            let changed =
                                encoder_target.store(width, height, decision.target_bitrate_bps);
                            if changed {
                                if let Some(handle) = capture.as_deref_mut() {
                                    handle.reconfigure(CaptureTarget {
                                        width,
                                        height,
                                        bitrate_bps: decision.target_bitrate_bps,
                                    });
                                }
                                tracing::info!(
                                    width,
                                    height,
                                    bitrate_bps = decision.target_bitrate_bps,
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

    if let Some(task) = stats_task {
        task.abort();
    }
    if let Some(sender) = &sender {
        log_sender_stats(sender, "OYN2 sender stats at session end");
    }
    if let Some(handle) = capture.as_mut() {
        handle.stop();
    }
    audio_mode.store(AudioMode::Off as u8, Ordering::Relaxed);
    audio_stop.store(true, Ordering::Relaxed);
    if let Some(audio) = audio_capture {
        audio.stop();
    }
    // A transfer that was still running when the session ended: delete the
    // partial file now, and again through the sink's `Drop` if this is skipped.
    if let Some(files) = files.as_mut() {
        files.abort();
    }
    input.release_all();
    writer.abort();
    result
}

/// The `wake` interfaces a session may advertise.
///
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
