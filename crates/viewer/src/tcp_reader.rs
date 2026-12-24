//! The OYN1 read loop: one framed packet at a time, decoded through
//! `oyna_protocol`, handed to the sink or the metrics.
//!
//! The framing rules are the protocol crate's: the header is validated before
//! the payload is allocated, so a corrupt length cannot reserve 4 GiB, and an
//! unassigned packet type is ignored rather than closing the connection. Audio,
//! clipboard and notice payloads are size-capped exactly as the Tauri client
//! caps them.

use std::io;
use std::sync::Arc;

use oyna_protocol::{
    AUDIO_ENCODING_OPUS, AUDIO_ENCODING_PCM, AUDIO_HEADER_SIZE, AudioEncoding, AudioHeader,
    CLIPBOARD_LIMIT, HEADER_SIZE, NOTICE_LIMIT, PacketHeader, PacketType, ProtocolError,
    TimingSample, VideoFrame, decode_header, opus_frames,
};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;

use crate::session::{BoxedReadHalf, SessionLink, SessionShared};
use crate::sink::{AccessUnit, AudioPacket, CloseReason, HostFeatures, SessionSink};

/// Largest audio payload accepted: 20 ms of 48 kHz stereo float is ~7.7 KiB,
/// so this only stops a hostile or confused host from allocating.
const AUDIO_LIMIT: usize = 256 * 1024;
/// Largest capabilities document accepted (the hosts send well under 1 KiB).
const CAPABILITIES_LIMIT: usize = 32 * 1024;

/// A framing failure while reading the control connection.
#[derive(Debug)]
pub(crate) enum ReadError {
    Io(io::Error),
    Protocol(ProtocolError),
    /// The handshake wanted a hello ack but the host sent another type first.
    ExpectedAck(u8),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "{error}"),
            Self::Protocol(error) => write!(formatter, "{error}"),
            Self::ExpectedAck(kind) => {
                write!(formatter, "expected hello ack, got packet type {kind}")
            }
        }
    }
}

impl ReadError {
    pub(crate) fn into_close(self) -> CloseReason {
        match self {
            Self::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof => {
                CloseReason::HostClosed
            }
            Self::Io(error) => CloseReason::Disconnected(error.to_string()),
            Self::Protocol(error) => CloseReason::Protocol(error.to_string()),
            Self::ExpectedAck(kind) => {
                CloseReason::Protocol(format!("expected hello ack, got packet type {kind}"))
            }
        }
    }
}

/// Read exactly one OYN1 frame from a stream.
pub(crate) async fn read_frame<R>(reader: &mut R) -> Result<(PacketHeader, Vec<u8>), ReadError>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; HEADER_SIZE];
    reader
        .read_exact(&mut header)
        .await
        .map_err(ReadError::Io)?;
    let header = decode_header(&header).map_err(ReadError::Protocol)?;
    let length = header.payload_len_usize().map_err(ReadError::Protocol)?;
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(ReadError::Io)?;
    Ok((header, payload))
}

/// Reads the greeting until the hello ack arrives.
///
/// A host may write a trusted-device packet before the backend queues its ack.
/// The macOS proxy does exactly that: it forwards a pending one-off approval
/// request as soon as TLS is up, ahead of the ack the backend sends when it
/// reads the hello. Trust records, advertising keys and approval requests are
/// informational during the handshake, so they are skipped; the session reader
/// handles any that arrive later.
pub(crate) async fn read_hello_ack<R>(reader: &mut R) -> Result<(PacketHeader, Vec<u8>), ReadError>
where
    R: AsyncRead + Unpin,
{
    loop {
        let (header, payload) = read_frame(reader).await?;
        if header.raw_type == oyna_protocol::TYPE_ACK {
            return Ok((header, payload));
        }
        if matches!(
            header.raw_type,
            oyna_protocol::TYPE_TRUST
                | oyna_protocol::TYPE_ADV_KEY
                | oyna_protocol::TYPE_APPROVAL_REQUEST
        ) {
            tracing::debug!(
                packet = header.raw_type,
                "skipping a packet that arrived before the hello ack"
            );
            continue;
        }
        return Err(ReadError::ExpectedAck(header.raw_type));
    }
}

/// Reads until the host closes the connection or the handle closes the session.
pub(crate) async fn run(
    mut read_half: BoxedReadHalf,
    link: Arc<SessionLink>,
    shared: Arc<SessionShared>,
    mut close: watch::Receiver<bool>,
) -> CloseReason {
    let sink = Arc::clone(shared.sink());
    loop {
        if *close.borrow() {
            return CloseReason::Closed;
        }
        let frame = tokio::select! {
            biased;
            changed = close.changed() => {
                if changed.is_err() || *close.borrow() {
                    return CloseReason::Closed;
                }
                continue;
            }
            frame = read_frame(&mut read_half) => frame,
        };
        match frame {
            Ok((header, payload)) => {
                // Even an unknown packet type proves the link is alive.
                link.note_rx();
                dispatch(&shared, &link, &*sink, header, &payload);
            }
            Err(error) => return error.into_close(),
        }
    }
}

fn dispatch(
    shared: &SessionShared,
    link: &SessionLink,
    sink: &dyn SessionSink,
    header: PacketHeader,
    payload: &[u8],
) {
    let Some(kind) = PacketType::from_wire(header.raw_type) else {
        // Forward compatibility: a packet type this build does not know is not
        // a framing error and must not end the session.
        tracing::debug!(raw = header.raw_type, "unknown OYN1 packet type");
        return;
    };
    match kind {
        PacketType::Pong => match oyna_protocol::Pong::decode(payload) {
            Ok(pong) => {
                tracing::debug!(
                    len = payload.len(),
                    client_send = pong.client_send_us,
                    "pong"
                );
                shared.metrics().record_pong(
                    pong.client_send_us,
                    pong.host_recv_us,
                    pong.host_send_us,
                    shared.clock.now_us(),
                );
            }
            Err(error) => tracing::debug!(?error, len = payload.len(), "pong decode failed"),
        },
        PacketType::Timing => {
            if let Ok(sample) = TimingSample::decode(payload) {
                shared.metrics().record_timing(sample);
            }
        }
        PacketType::Video => {
            // When the session moved video to OYN2, any OYN1 video is a stale
            // duplicate; the Tauri client ignores it the same way.
            if !link.media().is_tcp() {
                return;
            }
            match VideoFrame::decode(payload) {
                Ok(frame) => sink.on_video(AccessUnit {
                    pts_us: frame.header.pts_us,
                    keyframe: frame.header.keyframe,
                    data: frame.data,
                    // OYN1 video carries no input tag. Tagging is a game-mode
                    // measurement and game mode is OYN2 (plan 14 M7).
                    input_seq: None,
                }),
                Err(error) => tracing::warn!(?error, "dropping a short video payload"),
            }
        }
        PacketType::Audio => deliver_audio(sink, payload),
        PacketType::Clipboard => {
            if payload.len() > CLIPBOARD_LIMIT {
                tracing::warn!(length = payload.len(), "ignoring an oversized clipboard");
                return;
            }
            match std::str::from_utf8(payload) {
                Ok(text) if header.flags & oyna_protocol::CLIPBOARD_FLAG_SYNC != 0 => {
                    sink.on_clipboard_sync(text);
                }
                Ok(text) => sink.on_clipboard(text),
                Err(error) => tracing::warn!(%error, "clipboard payload is not UTF-8"),
            }
        }
        PacketType::ClipboardPicture => {
            if !sink.takes_clipboard_pictures()
                || oyna_protocol::clipboard_picture_info(payload).is_none()
            {
                tracing::warn!(length = payload.len(), "ignoring a clipboard picture");
                return;
            }
            let sync = header.flags & oyna_protocol::CLIPBOARD_FLAG_SYNC != 0;
            sink.on_clipboard_picture(payload, sync);
        }
        PacketType::Notice => {
            if payload.len() > NOTICE_LIMIT {
                tracing::warn!(length = payload.len(), "ignoring an oversized notice");
                return;
            }
            match std::str::from_utf8(payload) {
                Ok(text) => {
                    sink.on_notice(text);
                    if text.starts_with("Taken over by ") || text.starts_with("Cast switched to ") {
                        shared.finish(&CloseReason::HostClosed);
                    }
                }
                Err(error) => tracing::warn!(%error, "notice payload is not UTF-8"),
            }
        }
        PacketType::Capabilities => {
            if payload.len() > CAPABILITIES_LIMIT {
                tracing::warn!(
                    length = payload.len(),
                    "ignoring an oversized capabilities document"
                );
                return;
            }
            if let Some(features) = HostFeatures::parse(payload) {
                // Plan 10: the host offered sequenced input over the OYN2
                // socket. Without this object every event stays on OYN1 4/5.
                if features
                    .udp_input
                    .as_ref()
                    .is_some_and(crate::sink::HostUdpInput::is_usable)
                {
                    if link.enable_udp_input() {
                        tracing::info!("input uses sequenced OYN2 datagrams");
                    }
                } else {
                    link.disable_udp_input();
                }
                shared.note_host_opus(features.supports_opus());
                // Plan 17 WK2: a trusted host's wake details belong with its
                // device record, so the next "asleep" attempt can find them
                // without a live session. One-off and unauthenticated sessions
                // have no host key and store nothing.
                if let Some(wake) = features.wake.as_ref()
                    && let (Some(device), Some(host_key)) = (link.device(), link.host_key())
                {
                    let details = crate::wake::stored_details(wake);
                    match device.store_wake(host_key, details) {
                        Ok(true) => tracing::info!("stored wake details for a trusted host"),
                        Ok(false) => {
                            tracing::debug!("the host offered wake details but is not trusted");
                        }
                        Err(error) => tracing::warn!(%error, "could not store wake details"),
                    }
                }
                shared.note_features(&features);
                sink.on_capabilities(&features);
            } else {
                tracing::warn!("capabilities document is not JSON");
            }
        }
        PacketType::FileReply
        | PacketType::FileCredit
        | PacketType::FileCancel
        | PacketType::FileDone => shared.file_link().deliver(kind, payload),
        PacketType::AdvKey => {
            // Plan 14 PR2: the host's advertising key belongs with its device
            // record so the next scan can turn its daily rid into a real name.
            // Only a trusted device session has a host key; a one-off or plain
            // session stores nothing.
            let key = match oyna_protocol::decode_adv_key(payload) {
                Ok(key) => key,
                Err(error) => {
                    tracing::warn!(?error, "dropping a malformed advertising key");
                    return;
                }
            };
            let (Some(device), Some(host_key)) = (link.device(), link.host_key()) else {
                return;
            };
            match device.store_advertising_key(host_key, key) {
                Ok(true) => tracing::debug!("stored the host's advertising key"),
                Ok(false) => {
                    tracing::debug!("the host sent an advertising key but is not trusted");
                }
                Err(error) => tracing::warn!(%error, "could not store the advertising key"),
            }
        }
        PacketType::Trust => {
            let Some(device) = link.device() else {
                return;
            };
            match device.apply_record(payload) {
                Ok(Some(event)) => tracing::info!(?event, "applied a signed trust record"),
                Ok(None) => tracing::debug!("trust record applied without a change"),
                Err(error) => tracing::warn!(%error, "refused a trust record"),
            }
        }
        PacketType::ApprovalRequest => {
            // A headless host asks a trusted device to approve a one-off
            // viewer. Answering means signing with this device's identity and
            // showing a person the request, which is the pairing UI's job
            // (plan 03 M6); a library must not approve silently.
            tracing::warn!(
                bytes = payload.len(),
                "ignoring a one-off approval request; approvals belong to the pairing UI"
            );
        }
        PacketType::ResumeToken => {
            if let Ok(token) = oyna_protocol::decode_resume_token(payload) {
                tracing::info!("received fast resume token from host (Phase 2 D8 / SC2)");
                shared.save_resume_token(token);
            }
        }
        PacketType::Control => {
            // Phase 3 plan 02 M4: the host's confirmation of a mode change, and
            // its own `HostFullscreen` source. Anything else on this type is a
            // command the viewer does not act on.
            let Ok(event) = oyna_protocol::ControlEvent::decode(payload) else {
                tracing::debug!(len = payload.len(), "dropping a short control payload");
                return;
            };
            let Some(command) = oyna_protocol::SetMode::from_control(&event) else {
                return;
            };
            let now_ms = shared.session_ms();
            if let Some(mode) = shared.apply_host_mode(command, now_ms) {
                tracing::info!(?mode, source = ?command.source, "session mode confirmed");
                sink.on_mode(mode, command.source);
            }
        }
        PacketType::CursorUpdate => {
            // Phase 3 plan 07 M6: the host's cursor, so the shell can lock the
            // pointer when a game takes the mouse. Only the captured bit is
            // reported: the position is plan 10's local cursor, which is a
            // separate change.
            match oyna_protocol::CursorUpdate::decode(payload) {
                Ok(update) => {
                    let captured = update.captured();
                    if shared.set_cursor_captured(captured) {
                        sink.on_cursor_captured(captured);
                    }
                }
                Err(error) => tracing::debug!(?error, "dropping a malformed cursor update"),
            }
        }
        PacketType::Rumble => {
            // Phase 3 plan 03: the TCP fallback for a viewer whose UDP path is
            // blocked. The ttl is the same, so a lost stop still ends.
            match oyna_protocol::gamepad::Rumble::decode(payload) {
                Ok(command) => shared.apply_rumble(command, std::time::Instant::now()),
                Err(error) => tracing::debug!(?error, "dropping a malformed rumble command"),
            }
        }
        _ => {}
    }
}

fn deliver_audio(sink: &dyn SessionSink, payload: &[u8]) {
    if payload.len() > AUDIO_LIMIT {
        tracing::warn!(length = payload.len(), "ignoring an oversized audio packet");
        return;
    }
    let header = match AudioHeader::decode(payload) {
        Ok(header) => header,
        Err(error) => {
            tracing::warn!(?error, "dropping a short audio packet");
            return;
        }
    };
    match header.encoding {
        AUDIO_ENCODING_PCM => {
            let Some(body) = payload.get(AUDIO_HEADER_SIZE..) else {
                return;
            };
            sink.on_audio(AudioPacket {
                pts_us: header.pts_us,
                sample_rate: header.sample_rate,
                channels: header.channels,
                encoding: AudioEncoding::Pcm,
                samples_per_frame: header.parameter,
                data: body,
                lost_before: 0,
            });
        }
        AUDIO_ENCODING_OPUS => match opus_frames(payload) {
            Ok(frames) => {
                for frame in frames {
                    sink.on_audio(AudioPacket {
                        pts_us: header.pts_us,
                        sample_rate: header.sample_rate,
                        channels: header.channels,
                        encoding: AudioEncoding::Opus,
                        samples_per_frame: header.parameter,
                        data: frame,
                        lost_before: 0,
                    });
                }
            }
            Err(error) => tracing::warn!(?error, "dropping a malformed Opus audio packet"),
        },
        other => tracing::debug!(encoding = other, "unknown audio encoding"),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    fn packet(kind: u8, payload: &[u8]) -> Vec<u8> {
        oyna_protocol::packet(kind, 0, payload)
    }

    #[tokio::test]
    async fn read_hello_ack_skips_a_pre_ack_approval_request() {
        let (mut client, mut host) = tokio::io::duplex(4096);
        let ack = oyna_protocol::hello_ack(0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 0, 0, 0);
        let request = packet(oyna_protocol::TYPE_APPROVAL_REQUEST, b"pending");
        let trust = packet(oyna_protocol::TYPE_TRUST, b"record");
        let key = packet(oyna_protocol::TYPE_ADV_KEY, &[7; 32]);
        host.write_all(&request).await.unwrap();
        host.write_all(&trust).await.unwrap();
        host.write_all(&key).await.unwrap();
        host.write_all(&ack).await.unwrap();

        let (header, payload) = read_hello_ack(&mut client).await.expect("the ack");
        assert_eq!(header.raw_type, oyna_protocol::TYPE_ACK);
        assert_eq!(payload, ack[oyna_protocol::HEADER_SIZE..]);
    }

    #[tokio::test]
    async fn read_hello_ack_rejects_video_before_the_ack() {
        let (mut client, mut host) = tokio::io::duplex(4096);
        host.write_all(&packet(oyna_protocol::TYPE_VIDEO, b"frame"))
            .await
            .unwrap();

        let error = read_hello_ack(&mut client).await.expect_err("not an ack");
        assert_eq!(
            error.to_string(),
            format!(
                "expected hello ack, got packet type {}",
                oyna_protocol::TYPE_VIDEO
            )
        );
    }
}
