use super::AUDIO_MESSAGE_KIND;
use super::BoxedReadHalf;
use super::CAPABILITIES_LIMIT;
use super::CAPABILITIES_MESSAGE_KIND;
use super::CLIPBOARD_LIMIT;
use super::CLIPBOARD_MESSAGE_KIND;
use super::CONTROL_AUDIO;
use super::DEFAULT_STREAM;
use super::FEEDBACK_TICK;
use super::NACK_TICK;
use super::NOTICE_LIMIT;
use super::NOTICE_MESSAGE_KIND;
use super::PEER_IDLE_TIMEOUT;
use super::TYPE_AUDIO;
use super::TYPE_CAPABILITIES;
use super::TYPE_FEEDBACK;
use super::TYPE_NACK;
use super::TYPE_VIDEO;
use super::UDP_LOSS_ENV;
use super::UDP_RECEIVE_BUFFER;
use super::UDP_REORDER_GRACE;
use super::VIDEO_MESSAGE_KIND;
use super::audio::AudioHandle;
use super::audio::UdpAudio;
use super::audio::host_lists_opus;
use super::metrics::MetricsHandle;
use super::session::UdpSession;
use super::session::UplinkNacks;
use super::wire::PeerRead;
use super::wire::client_monotonic_us;
use super::wire::control_packet;
use super::wire::handle_metrics_packet;
use super::wire::micros_u32;
use super::wire::packet;
use super::wire::ping_packet;
use super::wire::read_packet_bounded;
use super::wire::read_u32;
use super::{TYPE_CLIPBOARD, TYPE_NOTICE};
use orchardpane_transport::CompletedFrame;
use orchardpane_transport::FrameReorderer;
use orchardpane_transport::NackPolicy;
use orchardpane_transport::Receiver;
use orchardpane_transport::encode_feedback;
use orchardpane_transport::encode_nack;
use orchardpane_transport::latency::Stage;
use std::time::Duration;
use std::time::Instant;
use tauri::AppHandle;
use tauri::Emitter;
use tauri::ipc::Channel;
use tauri::ipc::InvokeResponseBody;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
#[derive(Debug, Default)]
pub(super) struct PtsUnwrapper {
    pub(super) last: u32,
    pub(super) epoch: u64,
    pub(super) started: bool,
}

impl PtsUnwrapper {
    pub(super) fn unwrap(&mut self, pts_us: u32) -> u64 {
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

pub(super) fn frame_message(frame: &CompletedFrame, pts_us: u64) -> Vec<u8> {
    let mut message = Vec::with_capacity(12 + frame.data.len());
    message.push(VIDEO_MESSAGE_KIND);
    message.push(u8::from(frame.keyframe));
    message.extend_from_slice(&[0, 0]);
    message.extend_from_slice(&pts_us.to_be_bytes());
    message.extend_from_slice(&frame.data);
    message
}

pub(super) fn emit_frames(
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

pub(super) fn request_keyframe(tx: &mpsc::Sender<Vec<u8>>) {
    if let Err(error) = tx.try_send(control_packet(1, 0)) {
        tracing::debug!(?error, "tx.try_send failed");
    }
}

/// Records the host's audio codecs and renegotiates if Opus became possible.
pub(super) fn note_capabilities(audio: &AudioHandle, tx: &mpsc::Sender<Vec<u8>>, payload: &[u8]) {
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
pub(super) fn spawn_tcp_reader(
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
pub(super) struct LossInjector {
    pub(super) percent: u32,
    pub(super) state: u32,
}

impl LossInjector {
    pub(super) fn from_env() -> Self {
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

    pub(super) fn should_drop(&mut self) -> bool {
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

pub(super) fn spawn_udp_reader(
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
pub(super) fn send_audio(on_frame: &Channel<InvokeResponseBody>, messages: Vec<Vec<u8>>) -> bool {
    for message in messages {
        if let Err(error) = on_frame.send(InvokeResponseBody::Raw(message)) {
            crate::app_log::append(&format!("udp reader audio channel closed: {error}"));
            return false;
        }
    }
    true
}

pub(super) fn spawn_clock(tx: mpsc::Sender<Vec<u8>>, cancel: CancellationToken) -> JoinHandle<()> {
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
