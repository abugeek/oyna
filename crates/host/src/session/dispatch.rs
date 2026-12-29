//! OYN1 control-loop packet dispatch for an active host session.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use oyna_protocol::{
    self as protocol, AudioMode, CONTROL_AUDIO, CONTROL_CLIPBOARD_READ,
    CONTROL_REQUEST_CAPABILITIES, CONTROL_REQUEST_KEYFRAME, CONTROL_SELECT_DISPLAY,
    CONTROL_SET_BITRATE, CONTROL_SET_FPS, ControlEvent, FeedbackEvent, GamepadEvent, InputBatch,
    KeyEvent, MouseEvent, NackEvent, PacketType, StreamClose, StreamOpen, TYPE_APPROVAL,
    TYPE_CLIPBOARD, TYPE_CLIPBOARD_PICTURE, TYPE_CONTROL, TYPE_FEEDBACK, TYPE_FILE_CANCEL,
    TYPE_FILE_DATA, TYPE_FILE_OFFER, TYPE_GAMEPAD, TYPE_INPUT_SEQ, TYPE_KEY, TYPE_MOUSE, TYPE_NACK,
    TYPE_NAME_UPDATE, TYPE_PING, TYPE_TIER_UPGRADE_ACCEPT, TYPE_TIER_UPGRADE_REQUEST, TYPE_TRUST,
};
use oyna_transport::{NackRequest, ReceiverReport, ThreadedSender};
use tokio::sync::mpsc;

use super::helpers::{
    apply_pad_state, apply_stream0_share, feed_input_batch, lock_input, lock_mode, lock_pads,
    read_u64,
};
use super::{
    MediaKeys, MediaSink, TYPE_PAD_ATTACH, TYPE_PAD_DETACH, TYPE_PEN, TYPE_STREAM_CLOSE,
    TYPE_STREAM_OPEN, TYPE_TOUCH, TrustSync,
};
use crate::admission::ViewerAccess;
use crate::audio_redundancy::AudioRedundancyTuner;
use crate::backend::{Backends, CaptureHandle, CaptureTarget, MuteGuard};
use crate::capabilities::Capabilities;
use crate::control::{
    ControlLimits, EncoderTarget, KeyframeGate, handle_control, rfb_buttons, scaled_dimension,
};
use crate::display_policy::DisplayPolicy;
use crate::engine::EngineConfig;
use crate::files::{SessionFiles, decline, refusal};
use crate::gamepad::SharedPads;
use crate::input_udp::SharedInput;
use crate::permissions::HostAction;
use crate::prompter::FilePrompt;
use crate::streams::{SessionStreams, StreamContext};

#[allow(clippy::too_many_arguments, clippy::cast_precision_loss)]
pub(super) async fn handle_packet(
    kind: u8,
    payload: Vec<u8>,
    peer: SocketAddr,
    viewer_id: u64,
    local_client: bool,
    log_input: bool,
    access: &mut ViewerAccess,
    mouse_events: &mut u64,
    input: &SharedInput,
    pads: &SharedPads,
    input_tag: &crate::input_tag::InputTag,
    mode_policy: &Arc<Mutex<oyna_protocol::ModePolicy>>,
    backends: &Backends,
    packet_tx: &mpsc::Sender<Vec<u8>>,
    capture: &mut Option<Box<dyn CaptureHandle>>,
    sender: Option<&Arc<ThreadedSender>>,
    encoder_target: &mut EncoderTarget,
    target_width: u32,
    target_height: u32,
    audio_mode: &Arc<AtomicU8>,
    speaker_mute_guard: &mut Option<Box<dyn MuteGuard>>,
    audio_redundancy: &mut AudioRedundancyTuner,
    display_policy: &mut DisplayPolicy,
    display_streams: &mut SessionStreams,
    multi_offered: Option<oyna_protocol::MultiDisplayCapability>,
    files: &mut Option<SessionFiles>,
    trust: Option<&TrustSync>,
    capabilities: &Capabilities,
    opus_offered: bool,
    speaker_mute_enabled: &mut bool,
    paused: &Arc<AtomicBool>,
    force_keyframe: &Arc<AtomicBool>,
    sink: &Arc<MediaSink>,
    preconnect_deadline: &mut Option<tokio::time::Instant>,
    session_started: Instant,
    audio_game: &Arc<AtomicBool>,
    config: &EngineConfig,
    keys: MediaKeys<'_>,
    epoch_us: &Arc<AtomicU64>,
    visitor_files_ok: &mut bool,
    extras: &mut super::extras::SessionExtras,
    limited_keyframes: &mut KeyframeGate,
) {
    match kind {
        TYPE_MOUSE => {
            if let Some(event) = MouseEvent::parse(&payload) {
                *mouse_events = mouse_events.wrapping_add(1);
                if log_input
                    && (event.action != 0 || event.buttons != 0 || mouse_events.is_multiple_of(60))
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
                        lock_input(input).0.relative_pointer(
                            rfb_buttons(event.buttons),
                            event.x.cast_signed(),
                            event.y.cast_signed(),
                            event.scroll_x,
                            event.scroll_y,
                        );
                    }
                } else if access.allows(HostAction::PointerInput, Instant::now()) {
                    {
                        let mut guard = lock_input(input);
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
                    lock_input(input).0.key(event.down, event.keysym);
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
                    input,
                    pads,
                    input_tag,
                    viewer_id,
                    peer,
                    log_input,
                    *access,
                    &batch.events,
                    Instant::now(),
                )
                && let Some(sender) = sender
                && let Err(error) = sender.input_ack(ack)
            {
                tracing::debug!(?error, "sender.input_ack failed");
            }
        }
        TYPE_GAMEPAD => {
            // The legacy 13-byte message (8-bit triggers, 16-bit buttons).
            // A viewer that speaks `udpInput` version 2 sends kind 5
            // instead; this stays for an older viewer and for the TCP
            // fallback.
            if super::helpers::pad_allowed(&backends.gamepads, *access, Instant::now())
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
            if super::helpers::pad_allowed(&backends.gamepads, *access, Instant::now())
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
        TYPE_NAME_UPDATE => {
            if let Some(trust) = trust {
                match trust.runtime.apply_name_update(&trust.peer_key, &payload) {
                    Ok(true) => tracing::info!(%peer, "peer device name updated"),
                    Ok(false) => {
                        tracing::debug!(%peer, "ignored stale or replayed peer name update");
                    }
                    Err(error) => tracing::warn!(%error, %peer, "refused invalid name update"),
                }
            }
        }
        TYPE_TIER_UPGRADE_REQUEST => {
            // Security invariant: a peer can never move itself into `My
            // Devices`. A Saved device asking for it used to be promoted on
            // the spot, and on hosts whose unlock prompt is a no-op (the CLI
            // Mac host, Windows without Hello) nobody was asked at all. Only
            // this device's own person promotes a device, from its own
            // device list, behind the unlock prompt.
            if trust.is_some() {
                tracing::warn!(
                    %peer,
                    "refused a tier upgrade request; promote the device on this host instead"
                );
            }
        }
        TYPE_TIER_UPGRADE_ACCEPT => {
            // Security invariant: a peer may never unilaterally self-promote to
            // `My Devices` via an unsolicited `TierUpgradeAccept`. Only a
            // host-initiated `TierUpgradeRequest` carrying a tracked nonce may
            // be completed by a matching accept, and the host never initiates
            // tier-upgrade requests on this path.
            tracing::warn!(
                %peer,
                "refused unsolicited tier upgrade accept (no outstanding host-initiated request)"
            );
        }
        TYPE_CONTROL => {
            if let Some(event) = ControlEvent::parse(&payload) {
                let now = Instant::now();
                match event.command {
                    33..=35
                        if payload.len() == 5
                            && trust.is_some()
                            && !access.one_off()
                            && access.allows(HostAction::PointerInput, now)
                            && !paused.load(Ordering::Relaxed) =>
                    {
                        extras.stroke.point(
                            viewer_id,
                            display_streams.mark_display(),
                            event.command,
                            event.value,
                        );
                    }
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
                                *speaker_mute_guard = None;
                            } else if *speaker_mute_enabled
                                && speaker_mute_guard.is_none()
                                && let Some(muter) = backends.audio_mute.as_ref()
                            {
                                match muter.mute() {
                                    Ok(guard) => *speaker_mute_guard = Some(guard),
                                    Err(error) => {
                                        tracing::warn!(%error, "failed to mute host audio output");
                                    }
                                }
                            }
                        }
                    }
                    oyna_protocol::CONTROL_CLIPBOARD_SYNC => {
                        let on = event.value != 0;
                        tracing::info!(%peer, on, "viewer set clipboard sync");
                        if let Some(text) = extras.set_clipboard_sync(
                            event.value,
                            *access,
                            &backends.clipboard,
                            packet_tx,
                        ) {
                            let packet = protocol::clipboard_packet_with_flags(
                                &text,
                                protocol::CLIPBOARD_FLAG_SYNC,
                            );
                            if let Err(error) = packet_tx.send(packet).await {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                    }
                    oyna_protocol::CONTROL_RECEIVE_FILES => {
                        let on = event.value != 0;
                        tracing::info!(%peer, on, "viewer can receive files");
                        extras.set_viewer_receives_files(on);
                    }
                    CONTROL_CLIPBOARD_READ if access.allows(HostAction::ClipboardRead, now) => {
                        if let Some(text) =
                            extras.read_clipboard(event.value, &backends.clipboard, packet_tx)
                        {
                            tracing::info!(bytes = text.len(), "clipboard read");
                            if let Err(error) =
                                packet_tx.send(protocol::clipboard_packet(&text)).await
                            {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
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
                            apply_stream0_share(encoder_target, capture, sender, share);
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
                    oyna_protocol::CONTROL_THUMBNAIL => {
                        let answered = sink.send_thumbnail(
                            preconnect_deadline.is_some() && paused.load(Ordering::Acquire),
                            access.allows(HostAction::Thumbnail, now),
                        );
                        tracing::info!(%peer, answered, "viewer asked for a device-card thumbnail");
                        if answered && let Some(c) = capture.as_deref_mut() {
                            c.request_keyframe();
                        }
                    }
                    oyna_protocol::CONTROL_ACTIVATE => {
                        tracing::info!(%peer, "pre-connected viewer activated session (Phase 2 D8)");
                        *preconnect_deadline = None;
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
                                let mut policy = lock_mode(mode_policy);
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
                                    encoder_target,
                                );
                                tracing::info!(
                                    fps,
                                    "the viewer's screen changed the frame rate; the encoder will reconfigure"
                                );
                            }
                        }
                    }
                    oyna_protocol::CONTROL_SPEAKER_MUTE
                        if access.allows(HostAction::AudioControl, now) =>
                    {
                        let should_mute = event.value != 0;
                        *speaker_mute_enabled = should_mute;
                        tracing::info!(%peer, should_mute, "session speaker mute toggled");
                        if !should_mute {
                            *speaker_mute_guard = None;
                        } else if audio_mode.load(Ordering::Relaxed) != AudioMode::Off as u8
                            && speaker_mute_guard.is_none()
                            && let Some(muter) = backends.audio_mute.as_ref()
                        {
                            match muter.mute() {
                                Ok(guard) => *speaker_mute_guard = Some(guard),
                                Err(error) => {
                                    tracing::warn!(%error, "failed to mute host audio output");
                                }
                            }
                        }
                    }
                    // The session loop's tick answers one that is held here.
                    CONTROL_REQUEST_KEYFRAME
                        if !access.control_allowed(now)
                            && access.allows(HostAction::RequestKeyframe, now) =>
                    {
                        limited_keyframes.request();
                        if limited_keyframes.take_due(now)
                            && let Some(capture) = capture.as_deref_mut()
                        {
                            capture.request_keyframe();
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
                                encoder_target,
                                sender,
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
                    lock_input(input).0.touch(&event);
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
                    lock_input(input).0.pen(&event);
                }
            }
        }
        oyna_protocol::TYPE_FILE_REPLY
        | oyna_protocol::TYPE_FILE_CREDIT
        | oyna_protocol::TYPE_FILE_DONE => {
            // Only a transfer this computer started gets these from a viewer.
            extras.route_file_packet(kind, &payload);
        }
        TYPE_FILE_CANCEL if extras.route_file_packet(kind, &payload) => {}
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
                && !*visitor_files_ok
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
                *visitor_files_ok = allowed;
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
                *visitor_files_ok = false;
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
                                .map_or_default(|session| session.saved_names().to_vec());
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
                                write_tx: packet_tx,
                                peer_ip: peer.ip(),
                                secrets,
                                epoch_us: Arc::clone(epoch_us),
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
                apply_stream0_share(encoder_target, capture, sender, share);
            }
        }
        TYPE_STREAM_CLOSE if access.allows(HostAction::CloseDisplayStream, Instant::now()) => {
            match StreamClose::decode(&payload) {
                Ok(close) => {
                    if let Some(share) = display_streams.close(close.stream_id) {
                        apply_stream0_share(encoder_target, capture, sender, share);
                    }
                }
                Err(error) => tracing::warn!(%error, "malformed streamClose"),
            }
        }
        TYPE_CLIPBOARD
            if access.allows(HostAction::ClipboardWrite, Instant::now())
                && payload.len() <= protocol::CLIPBOARD_LIMIT =>
        {
            match String::from_utf8(payload) {
                Ok(text) => {
                    if backends.clipboard.write_text(&text) {
                        tracing::info!(bytes = text.len(), "clipboard updated");
                        extras.remember_clipboard(&text);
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
        TYPE_CLIPBOARD_PICTURE if access.allows(HostAction::ClipboardWrite, Instant::now()) => {
            if !extras.write_clipboard_picture(payload, &backends.clipboard, packet_tx) {
                tracing::warn!(%peer, "ignoring a clipboard picture this host does not take");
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
                        let height = scaled_dimension(target_height, decision.resolution_percent);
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
}
