//! One viewer's session: hello, codec choice, the media sink, the OYN1 control
//! loop, ABR and teardown.
//!
//! Nothing here is platform-specific. Pixels never enter this module: the
//! capture backend already encoded them and hands over [`EncodedFrame`], and
//! input leaves through [`crate::InputSink`] only when admission allows it.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_protocol::{
    self as protocol, AudioMode, Hello, InputBatch, TYPE_APPROVAL_REQUEST, TYPE_NAME_UPDATE,
    TYPE_TRUST, UdpInputCapability,
};

use oyna_transport::codec;
use oyna_transport::{MAX_DATAGRAM_SIZE, SenderConfig, ThreadedSender, UPLINK_NACK};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::admission::ViewerAccess;
use crate::audio_redundancy::AudioRedundancyTuner;
use crate::backend::{
    AudioConfig, AudioOutput, Backends, CaptureConfig, CaptureHandle, DEFAULT_AUDIO_BITRATE_BPS,
    FrameSink, MuteGuard, ViewerScreen,
};
use crate::capabilities::Capabilities;
use crate::control::{EncoderTarget, KeyframeGate};
use crate::display_policy::DisplayPolicy;
use crate::engine::EngineConfig;
use crate::files::SessionFiles;
use crate::input_udp::{InputPipeline, SharedInput};
use crate::permissions::HostAction;
use crate::resume::ResumeTokenStore;
use crate::still::{RefineStep, StillRefiner};
use crate::streams::{DISPLAY_CHECK_INTERVAL, SessionStreams};
use crate::takeover::{ActiveSessionInfo, SessionCoordinator, SessionMessage};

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
/// How often a running session checks that its device is still trusted.
const TRUST_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// How often the host asks whether a full-screen game is in front (plan 02 M5).
///
/// The debounce is three seconds on and ten off, so a second of granularity is
/// a third of the shortest answer; anything finer would be a wake-up per frame
/// for no benefit.
const GAME_DETECT_TICK: Duration = Duration::from_secs(1);

mod dispatch;
mod extras;
mod handshake;
mod helpers;
mod listen;
mod media;

pub(crate) use helpers::{
    feed_input_batch, multi_display_offer, send_ack, send_ack_with_nonce, wake_interfaces,
};
pub(crate) use media::{MediaKeys, MediaSink, TrustSync, read_packet};

use helpers::{apply_stream0_share, lock_input, lock_mode, lock_pads, log_sender_stats};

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
    if initial_hello.is_none() && keys.token.is_some() && !access.one_off() {
        backends.display.prepare_display(config.monitor);
    }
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
    backends
        .observer
        .session_identified(peer, &helpers::viewer_label(trust, access));
    let (_registration, mut takeover_rx, mut messages_rx) =
        match (coordinator, session_info.clone()) {
            (Some(coord), Some(info)) => {
                let (reg, rx, n_rx) = coord.register(info);
                (Some(reg), Some(rx), Some(n_rx))
            }
            _ => (None, None, None),
        };

    let mut stream = stream;
    let greeting = if initial_hello.is_none() {
        let (kind, payload) = read_packet(&mut stream)
            .await
            .map_err(|e| format!("read hello or resume: {e}"))?;
        if kind == protocol::TYPE_LISTEN {
            if payload != [1]
                || !access.allows(HostAction::AudioControl, Instant::now())
                || access.one_off()
            {
                return Err("listening denied".into());
            }
            let trusted = trust
                .filter(|t| t.is_mine)
                .ok_or("listening requires My Devices")?;
            backends.observer.session_activated(peer);
            drop(messages_rx);
            let serve = listen::serve(stream, config, backends, trusted);
            if let Some(rx) = takeover_rx {
                return tokio::select! {
                    result = serve => result,
                    _ = rx => Ok(()),
                };
            }
            return serve.await;
        }
        Some((kind, payload))
    } else {
        None
    };
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    // The ACK, synchronous trust messages and capabilities must precede
    // TCP media. Only this task owns opening_tx, so dropping it after the
    // capabilities packet releases the writer even if a trust prompt is open.
    let (opening_tx, mut opening_rx) = mpsc::channel::<Vec<u8>>(8);
    let (packet_tx, mut packet_rx) = mpsc::channel::<Vec<u8>>(64);
    // Audio has its own queue and the writer polls it first. A video or
    // control burst must not sit in front of a 20 ms audio buffer on TCP.
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let writer = tokio::spawn(async move {
        while let Some(packet) = opening_rx.recv().await {
            // The viewer can be waiting for the ACK while native capture
            // opens. Do not rely on a later packet to drain buffered TLS.
            if write_half.write_all(&packet).await.is_err() || write_half.flush().await.is_err() {
                return;
            }
        }
        let mut awaiting_idr = true;
        loop {
            tokio::select! {
                biased;
                Some(packet) = audio_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                Some(packet) = packet_rx.recv() => {
                    let first_idr = awaiting_idr && protocol::decode_header(&packet).is_ok_and(|header| {
                        header.raw_type == protocol::TYPE_VIDEO && header.flags & protocol::VIDEO_FLAG_KEYFRAME != 0
                    });
                    let started = first_idr.then(Instant::now);
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                    if let Some(started) = started {
                        // A static display may never emit a follow-up packet.
                        if write_half.flush().await.is_err() {
                            break;
                        }
                        awaiting_idr = false;
                        tracing::info!(
                            bytes = packet.len(),
                            write_us = started.elapsed().as_micros() as u64,
                            "oyna_first_tcp_video"
                        );
                    }
                }
                else => break,
            }
        }
    });

    let handshake::NegotiatedSession {
        hello,
        is_resumed,
        codec,
        _power,
    } = handshake::negotiate_session(
        greeting,
        &opening_tx,
        peer,
        backends,
        &mut access,
        trust,
        resume_tokens,
        session_info.as_ref(),
        initial_hello,
    )
    .await?;

    let is_preconnect = hello.wants_preconnect();
    if !is_preconnect {
        backends.observer.session_activated(peer);
    }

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

    let display = backends.display.display(monitor)?;
    let width = display.width & !1;
    let height = display.height & !1;
    // The request is a box to fit in, not a shape: clamping each side alone
    // put black bars in the picture and moved every touch by their width.
    let (target_width, target_height) = crate::control::fit_size(
        width,
        height,
        u32::from(hello.width).max(320),
        u32::from(hello.height).max(180),
    );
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
        &opening_tx,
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
        if let Err(error) = opening_tx.send(token_pkt).await {
            tracing::debug!(?error, "failed to send resume token");
        }
    }
    // Signed introductions and revocations go right after the ack, before any
    // video. Receiving never needs an unlock; sending does, which is why a
    // failure is non-fatal for the session. Only My Devices peers receive
    // introductions and headless approval requests.
    let mut approval_task: Option<tokio::task::JoinHandle<()>> = None;
    if let Some(trust) = trust {
        if trust.is_mine {
            // Off the session's path: the unlock can wait on a person (Windows
            // Hello, Touch ID) for as long as they take, and the picture must not
            // wait with it. The records follow whenever the unlock is answered;
            // the viewer applies them whenever they arrive.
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
        if opening_tx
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
        if let Ok(Some(update)) = trust.runtime.sign_name_update()
            && opening_tx
                .send(protocol::packet(TYPE_NAME_UPDATE, 0, &update.encode()))
                .await
                .is_err()
        {
            tracing::debug!(%peer, "could not send the device name update");
        }
        if trust.is_mine
            && let Some(hub) = trust.approvals.as_ref()
        {
            if let Some(pending) = hub.pending()
                && opening_tx
                    .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &pending))
                    .await
                    .is_err()
            {
                tracing::debug!(%peer, "could not send the pending approval request");
            }
            let mut requests = hub.subscribe();
            let tx = packet_tx.clone();
            approval_task = Some(tokio::spawn(async move {
                loop {
                    match requests.recv().await {
                        Ok(request) => {
                            if tx
                                .send(protocol::packet(TYPE_APPROVAL_REQUEST, 0, &request))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(skipped, "approval request subscriber lagged");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }));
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
    // Capture and system audio both wait on native callbacks. Neither wait
    // should block the ACK writer or hold up the other backend. UDP can
    // flow immediately. TCP media waits in its existing bounded queue.
    let display_source = Arc::clone(&backends.display);
    let video_sink = sink.clone() as Arc<dyn FrameSink>;
    let video_config = CaptureConfig {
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
    };
    let mut video_start = tokio::task::spawn_blocking(move || {
        match display_source.open(video_config, video_sink) {
            Ok(mut handle) => {
                // Wake a still display as soon as it opens.
                handle.request_keyframe();
                Some(handle)
            }
            Err(error) => {
                tracing::error!(%error, "capture failed to start");
                None
            }
        }
    });
    let audio_bitrate_bps = i32::try_from(config.audio_bitrate_kbps.saturating_mul(1_000))
        .unwrap_or(DEFAULT_AUDIO_BITRATE_BPS);
    // Keep audio ready for delayed control grants. A permanently watch-only
    // session can never select audio, so it needs no system capture stream.
    let audio_started = backends
        .audio
        .as_ref()
        .filter(|_| access.may_eventually_allow(HostAction::AudioControl))
        .map(|audio| {
            let audio = Arc::clone(audio);
            let settings = AudioConfig {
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
            };
            tokio::task::spawn_blocking(move || audio.start(settings))
        });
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
        let available = lock_pads(&backends.gamepads).available();
        (available && helpers::pad_allowed(&backends.gamepads, access, Instant::now()))
            .then(oyna_protocol::GamepadCapability::current)
    };
    // Phase 3 plan 02: game mode is offered only where a pad can be used (a
    // virtual pad on Windows, pads as keyboard and mouse on the Mac). A viewer that sees no `game` object hides the
    // Desk/Game switch and never sends `SET_MODE`.
    let game_offered = gamepad_offered.map(|_| oyna_protocol::GameCapability::current());
    let mut extras = extras::SessionExtras::new(access, trust.is_some());
    // The output ceiling is advertised in capabilities, not in the ACK.
    // Query the selected display after any requested refresh switch, off
    // the async worker, while capture opens and the writer flushes the ACK.
    let output = Arc::clone(&backends.display);
    let refresh = tokio::task::spawn_blocking(move || output.output_refresh_hz(monitor));
    let wake = wake_interfaces(trust.is_some(), backends.wake.as_deref());
    // Run `read_packet` in its own task so `tokio::select!` only polls a
    // cancel-safe `mpsc::Receiver`: firing `cursor_tick` or a notice mid-frame
    // can never cancel a partial `read_exact` and desynchronize OYN1 framing.
    let (reader_tx, mut reader_rx) = tokio::sync::mpsc::channel(64);
    let reader_task = tokio::spawn(async move {
        loop {
            let packet = tokio::select! {
                () = reader_tx.closed() => break,
                packet = read_packet(&mut read_half) => packet,
            };
            match packet {
                Ok(packet) => {
                    if reader_tx.send(Ok(packet)).await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = reader_tx.send(Err(format!("read packet: {error}"))).await;
                    break;
                }
            }
        }
    });

    // A viewer promoting a standby sends ACTIVATE first. The native capture
    // may already have encoded a picture inside open(). Release it immediately
    // on activation, preserving the ACK / capabilities / TCP media order.
    // Leave every other first packet for normal dispatch, in wire order.
    let mut deferred = None;
    // Poll the activation while either native backend is starting. UDP can
    // carry the cached IDR even if audio has not reported its capabilities.
    let (audio_result, opened, refresh_result) = {
        let opening = async {
            let audio = async {
                match audio_started {
                    Some(task) => Some(
                        task.await
                            .unwrap_or_else(|error| Err(format!("audio worker: {error}"))),
                    ),
                    None => None,
                }
            };
            let video = async {
                tokio::select! {
                    biased;
                    result = &mut video_start => Some(result),
                    () = sink.tcp_picture_ready.notified() => None,
                }
            };
            tokio::join!(audio, video, refresh)
        };
        tokio::pin!(opening);
        loop {
            tokio::select! {
                biased;
                result = &mut opening => break result,
                packet = reader_rx.recv(), if preconnect_deadline.is_some() && deferred.is_none() => {
                    let activate = matches!(&packet,
                        Some(Ok((protocol::TYPE_CONTROL, payload)))
                        if protocol::ControlEvent::parse(payload)
                            .is_some_and(|event| event.command == protocol::CONTROL_ACTIVATE)
                    );
                    if activate && preconnect_deadline.is_some_and(|d| tokio::time::Instant::now() < d) {
                        preconnect_deadline = None;
                        backends.observer.session_activated(peer);
                        sink.activate();
                    } else {
                        deferred = Some(packet);
                    }
                }
            }
        }
    };
    let host_max_fps = refresh_result.unwrap_or_else(|error| {
        tracing::warn!(%error, "display refresh probe unavailable");
        None
    });
    let mut display_policy = DisplayPolicy::new(host_max_fps, config.fps);
    let audio_capture = match audio_result {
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
    let capabilities = Capabilities::new(
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        audio_available,
        opus_offered,
        backends.display.display_name(),
    )
    .with_files(files.as_ref().map(SessionFiles::capability))
    .with_clipboard_sync(extras.clipboard_sync_offered())
    .with_clipboard(access, backends.clipboard.carries_pictures())
    .with_send_files(extras.send_files_offered())
    .with_multi_display(multi_offered)
    .with_wake(wake)
    .with_udp_input(udp_offered)
    .with_gamepad(gamepad_offered)
    .with_game(game_offered)
    // Phase 3 plan 08 M1: the highest frame rate this host can produce. A
    // viewer combines it with its own screen's refresh, so a 120 Hz tablet on a
    // 60 Hz PC is not asked for frames that never arrive.
    .with_max_fps(host_max_fps)
    .with_adv_key(trust.is_some())
    .with_view_only(access.view_only())
    // Plan 07 M6: only a host that can read its own cursor advertises this.
    .with_cursor(
        backends
            .cursor
            .is_some()
            .then(oyna_protocol::CursorCapability::current),
    );
    if let Err(error) = opening_tx.send(capabilities.packet()).await {
        tracing::debug!(?error, "opening_tx.send failed");
    }

    // A display can publish its first IDR inside open(), well before its
    // handle is ready. Release the writer immediately after capabilities.
    // It still drains the entire opening queue before any TCP media.
    drop(opening_tx);
    let mut capture: Option<Box<dyn CaptureHandle>> = match opened {
        Some(result) => result,
        None => video_start.await,
    }
    .map_err(|error| format!("capture worker: {error}"))?;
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
    // input task: whichever path delivers a sequence first applies it, and the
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
    // Sleep until the UDP uplink delivers input, even during a busy stream.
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
                let mut malformed = 0u64;
                while let Some(payload) = sender.receive_input().await {
                    tokio::task::consume_budget().await;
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
                        peer,
                        log_input,
                        access,
                        &batch.events,
                        now,
                    ) && sender.input_ack(ack).is_err()
                    {
                        return;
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
    let mut limited_keyframes = KeyframeGate::default();
    // A device removed on this host while its session runs is cut off within
    // about a second, instead of keeping the screen until it disconnects.
    let mut last_trust_check = Instant::now();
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
                takeover_rx = None;
                continue;
            }
            message = async {
                match &mut messages_rx {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                match message {
                    Some(SessionMessage::Notice(msg)) => {
                        let packet = protocol::packet(protocol::TYPE_NOTICE, 0, msg.as_bytes());
                        if let Err(error) = packet_tx.send(packet).await {
                            tracing::debug!(?error, "failed to send session notice");
                        }
                    }
                    Some(SessionMessage::SendFiles(paths)) => {
                        extras.send_files(&paths, peer, access, &packet_tx, &backends.observer);
                    }
                    None => messages_rx = None,
                }
                continue;
            }
            _ = cursor_tick.tick() => {
                if limited_keyframes.take_due(Instant::now())
                    && let Some(capture) = capture.as_mut()
                {
                    capture.request_keyframe();
                }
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
                if let Some(text) = extras.poll_clipboard(access, &backends.clipboard, &packet_tx) {
                    tracing::info!(bytes = text.len(), "clipboard synced to the viewer");
                    let packet = protocol::clipboard_packet_with_flags(&text, protocol::CLIPBOARD_FLAG_SYNC);
                    if let Err(error) = packet_tx.send(packet).await {
                        tracing::debug!(?error, "packet_tx.send failed");
                    }
                }
                if let Some(trust) = trust
                    && last_trust_check.elapsed() >= TRUST_CHECK_INTERVAL
                {
                    last_trust_check = Instant::now();
                    if !trust.runtime.still_trusts(&trust.peer_key) {
                        tracing::warn!(%peer, "the device was removed; ending its session");
                        break Err("the device was removed on this host".to_owned());
                    }
                }
                continue;
            }
            packet = async {
                match deferred.take() {
                    Some(packet) => packet,
                    None => reader_rx.recv().await,
                }
            } => match packet {
                Some(Ok(packet)) => packet,
                Some(Err(error)) => break Err(error),
                None => break Err("read packet: stream closed".to_owned()),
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
        dispatch::handle_packet(
            kind,
            payload,
            peer,
            viewer_id,
            local_client,
            log_input,
            &mut access,
            &mut mouse_events,
            &input,
            &pads,
            &input_tag,
            &mode_policy,
            backends,
            &packet_tx,
            &mut capture,
            sender.as_ref(),
            &mut encoder_target,
            target_width,
            target_height,
            &audio_mode,
            &mut speaker_mute_guard,
            &mut audio_redundancy,
            &mut display_policy,
            &mut display_streams,
            multi_offered,
            &mut files,
            trust,
            &capabilities,
            opus_offered,
            &mut speaker_mute_enabled,
            &paused,
            &force_keyframe,
            &sink,
            &mut preconnect_deadline,
            session_started,
            &audio_game,
            config,
            keys,
            &epoch_us,
            &mut visitor_files_ok,
            &mut extras,
            &mut limited_keyframes,
        )
        .await;
    };
    extras.finish();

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
    if let Some(task) = approval_task {
        task.abort();
    }
    // A viewer that leaves must not leave a pad plugged in: the game would see
    // a controller that is no longer there.
    let freed = lock_pads(&pads).detach_viewer(viewer_id);
    if !freed.is_empty() {
        tracing::info!(%peer, ?freed, "released this viewer's pads");
    }
    lock_input(&input).0.release_all();
    reader_task.abort();
    writer.abort();
    result
}
