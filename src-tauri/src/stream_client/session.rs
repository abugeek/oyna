use super::BoxedReadHalf;
use super::BoxedStream;
use super::BoxedWriteHalf;
use super::StreamManager;
use super::TYPE_ACK;
use super::UPLINK_RESEND_DELAY;
use super::metrics::StreamInfo;
use super::stream_key;
use super::wire::codec_name;
use super::wire::hello_packet;
use super::wire::parse_ack;
use super::wire::read_packet;
use super::wire::send_udp_punch;
use orchardpane_pairing::PairingError;
use orchardpane_pairing::PairingKey;
use orchardpane_pairing::open_paired;
use orchardpane_pairing::open_paired_v2;
use orchardpane_transport::HELLO_SESSION_KEYS;
use orchardpane_transport::Receiver;
use orchardpane_transport::SESSION_NONCE_LEN;
use orchardpane_transport::codec;
use orchardpane_transport::codec::Codec;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::net::UdpSocket;
pub(super) async fn enqueue(manager: &StreamManager, stream_id: Option<String>, packet: Vec<u8>) {
    let key = stream_key(stream_id);
    let guard = manager.inner.lock().await;
    if let Some(connection) = guard.get(&key) {
        // Input must never block the UI thread; a short bound keeps a wedged
        // socket from freezing pointer movement.
        if let Err(error) =
            tokio::time::timeout(Duration::from_millis(500), connection.tx.send(packet)).await
        {
            tracing::debug!(?error, "tokio::time::timeout failed");
        }
    }
}

pub(super) struct UdpSession {
    pub(super) socket: UdpSocket,
    pub(super) session_id: u32,
    pub(super) media_token: Option<[u8; 32]>,
    /// Per-session key nonce from the hello ack; `None` keys media from the token alone.
    pub(super) session_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Host sender address for sealed NACK datagrams. Set only for paired
    /// sessions whose host advertised the uplink; otherwise NACKs use TCP.
    pub(super) uplink_target: Option<SocketAddr>,
}

/// Sends sealed NACKs from the media socket, each twice.
pub(super) struct UplinkNacks {
    pub(super) target: SocketAddr,
    pub(super) resends: VecDeque<(Instant, Vec<u8>)>,
}

impl UplinkNacks {
    pub(super) fn new(target: SocketAddr) -> Self {
        Self {
            target,
            resends: VecDeque::new(),
        }
    }

    /// Seals and sends one encoded NACK. Returns false when it must go over
    /// TCP instead: the receiver declined to seal it (unpaired, or the
    /// uplink stopped getting answers) or the socket refused the datagram.
    pub(super) async fn send(
        &mut self,
        socket: &UdpSocket,
        receiver: &mut Receiver,
        encoded: &[u8],
        now: Instant,
    ) -> bool {
        let Some(sealed) = receiver.seal_uplink_nack(encoded, now) else {
            return false;
        };
        if !self.send_datagram(socket, &sealed).await {
            return false;
        }
        if self.resends.len() < 128 {
            self.resends.push_back((now + UPLINK_RESEND_DELAY, sealed));
        }
        true
    }

    /// Sends the second copies that are due.
    pub(super) async fn flush(&mut self, socket: &UdpSocket, now: Instant) {
        while self.resends.front().is_some_and(|(due, _)| *due <= now) {
            if let Some((_, datagram)) = self.resends.pop_front() {
                self.send_datagram(socket, &datagram).await;
            }
        }
    }

    pub(super) async fn send_datagram(&self, socket: &UdpSocket, datagram: &[u8]) -> bool {
        match socket.send_to(datagram, self.target).await {
            Ok(_) => true,
            Err(error) => {
                tracing::warn!(%error, target = %self.target, "OPV2 UDP NACK send failed; using TCP");
                false
            }
        }
    }
}

pub(super) struct OpenedSession {
    pub(super) info: StreamInfo,
    pub(super) read_half: BoxedReadHalf,
    pub(super) write_half: BoxedWriteHalf,
    pub(super) udp: Option<UdpSession>,
}

#[derive(Clone, Copy)]
pub(super) struct StreamRequest {
    pub(super) width: u16,
    pub(super) height: u16,
    pub(super) fps: u16,
    pub(super) bitrate_kbps: u32,
    pub(super) codec: u8,
    /// Codecs the client offers; `None` sends a legacy single-codec hello.
    pub(super) codec_mask: Option<u8>,
    pub(super) quality_percent: u8,
    pub(super) flags: u8,
    pub(super) udp: bool,
}

pub(super) enum OpenFailure {
    /// The host answered `.unsupported`, so another codec may work.
    Unsupported(Option<PairingKey>),
    /// The host only speaks OPA1; the caller must ask the user first.
    LegacyRequired,
    Message(String),
}

/// Stable machine-readable prefix for the legacy-consent error.
pub(crate) const LEGACY_PAIRING_REQUIRED_PREFIX: &str = "legacy_pairing_required:";

pub(super) fn legacy_pairing_required_message(address: &str) -> String {
    format!(
        "{LEGACY_PAIRING_REQUIRED_PREFIX} {address} may only support legacy pairing; \
         ask the user before allowing legacy pairing"
    )
}

/// A pairing credential plus the caller's explicit legacy choice.
pub(super) struct PairingAttempt<'a> {
    pub(super) key: &'a PairingKey,
    /// The original PIN text, required for OPA2 PIN enrolment.
    pub(super) pin: Option<&'a str>,
    /// Set only after the user explicitly consented to legacy pairing.
    pub(super) allow_legacy: bool,
}

pub(super) fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

pub(super) async fn open_session(
    address: &str,
    request: &StreamRequest,
    pairing: Option<&PairingAttempt<'_>>,
    client_id: &str,
) -> Result<OpenedSession, OpenFailure> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| OpenFailure::Message(format!("connect to {address}: timed out")))?
        .map_err(|e| OpenFailure::Message(format!("connect to {address}: {e}")))?;
    stream
        .set_nodelay(true)
        .map_err(|e| OpenFailure::Message(format!("set TCP_NODELAY: {e}")))?;
    // Keep the peer address before TLS/split; it is the destination for the
    // UDP punch when the host advertises its sender source port.
    let udp_peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());

    // Pinned TLS is authenticated before the first OPV1 byte. Paired OPV2
    // datagrams are sealed with a key derived from the pairing token.
    let (stream, paired_key): (BoxedStream, Option<PairingKey>) = if let Some(pairing) = pairing {
        if pairing.key.is_pin() {
            if pairing.allow_legacy {
                let tls =
                    tokio::time::timeout(Duration::from_secs(15), open_paired(stream, pairing.key))
                        .await
                        .map_err(|_| {
                            OpenFailure::Message(format!("TLS pairing with {address}: timed out"))
                        })?
                        .map_err(|error| {
                            OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
                        })?;
                (Box::new(tls), None)
            } else {
                let pin = pairing.pin.ok_or_else(|| {
                    OpenFailure::Message("PIN pairing is missing the PIN text".to_string())
                })?;
                match tokio::time::timeout(
                    Duration::from_secs(15),
                    open_paired_v2(stream, pin, client_id),
                )
                .await
                {
                    Ok(Ok((tls, key))) => {
                        let saved_address = address.to_string();
                        let saved_code = key.encode();
                        let saved = tauri::async_runtime::spawn_blocking(move || {
                            crate::storage::save_pairing_code(&saved_address, &saved_code)
                        })
                        .await;
                        match saved {
                            Ok(Ok(())) => {}
                            Ok(Err(error)) => {
                                return Err(OpenFailure::Message(format!(
                                    "store pairing code in keychain: {error}"
                                )));
                            }
                            Err(error) => {
                                return Err(OpenFailure::Message(format!(
                                    "pairing save task failed: {error}"
                                )));
                            }
                        }
                        (Box::new(tls), Some(key))
                    }
                    Ok(Err(PairingError::LegacyRejected)) => {
                        return Err(OpenFailure::LegacyRequired);
                    }
                    Ok(Err(error)) => {
                        return Err(OpenFailure::Message(format!(
                            "PAKE pairing with {address}: {error}"
                        )));
                    }
                    Err(_) => {
                        return Err(OpenFailure::Message(format!(
                            "PAKE pairing with {address}: timed out"
                        )));
                    }
                }
            }
        } else {
            let tls =
                tokio::time::timeout(Duration::from_secs(15), open_paired(stream, pairing.key))
                    .await
                    .map_err(|_| {
                        OpenFailure::Message(format!("TLS pairing with {address}: timed out"))
                    })?
                    .map_err(|error| {
                        OpenFailure::Message(format!("TLS pairing with {address}: {error}"))
                    })?;
            (Box::new(tls), None)
        }
    } else {
        (Box::new(stream), None)
    };
    let has_pairing = paired_key.is_some() || pairing.is_some();
    let media_token = paired_key
        .as_ref()
        .or_else(|| pairing.map(|pairing| pairing.key))
        .map(|key| *key.token());

    let use_udp = request.udp;
    let mut udp_socket = None;
    let mut udp_session_id = 0;
    let mut udp_port = None;
    if use_udp {
        let socket = UdpSocket::bind(("0.0.0.0", 0))
            .await
            .map_err(|e| OpenFailure::Message(format!("bind UDP: {e}")))?;
        let port = socket
            .local_addr()
            .map_err(|e| OpenFailure::Message(format!("read UDP address: {e}")))?
            .port();
        udp_session_id = new_session_id();
        udp_port = Some(port);
        udp_socket = Some(socket);
    }

    let (mut read_half, mut write_half) = tokio::io::split(stream);
    write_half
        .write_all(&hello_packet(
            request.width,
            request.height,
            request.fps,
            request.bitrate_kbps,
            request.codec,
            request.quality_percent,
            // A paired UDP session asks the host for per-session media keys.
            request.flags
                | if has_pairing && udp_port.is_some() {
                    HELLO_SESSION_KEYS
                } else {
                    0
                },
            udp_port,
            udp_session_id,
            request.codec_mask,
        ))
        .await
        .map_err(|e| OpenFailure::Message(format!("send hello: {e}")))?;

    // The host may still be starting ScreenCaptureKit (or waiting for the user
    // to answer the Screen Recording prompt), so give the handshake room.
    let (kind, payload, _recv_us) =
        tokio::time::timeout(Duration::from_secs(30), read_packet(&mut read_half))
            .await
            .map_err(|_| OpenFailure::Message(format!("{address} did not answer the handshake")))?
            .map_err(OpenFailure::Message)?;
    if kind != TYPE_ACK {
        return Err(OpenFailure::Message(format!(
            "expected hello ack, got packet type {kind}"
        )));
    }
    if payload.first() == Some(&2) {
        return Err(OpenFailure::Unsupported(paired_key));
    }
    let parsed = parse_ack(&payload).map_err(OpenFailure::Message)?;
    let udp = if parsed.udp {
        if let (Some(socket), Some(peer_ip), Some(source_port)) = (
            udp_socket.as_ref(),
            udp_peer_ip,
            (parsed.udp_source_port != 0).then_some(parsed.udp_source_port),
        ) {
            let target = SocketAddr::new(peer_ip, source_port);
            if let Err(error) = send_udp_punch(socket, target).await {
                // The media path can still work when the host is local or the
                // punch is unnecessary; keep the session and let UDP decide.
                tracing::warn!(%error, "UDP punch failed");
            } else {
                tracing::info!(%target, "UDP punch sent from the media socket");
            }
        }
        // Uplink datagrams are always sealed, so only paired sessions use it.
        let uplink_target = match (media_token.is_some() && parsed.uplink_nack, udp_peer_ip) {
            (true, Some(peer_ip)) => Some(SocketAddr::new(peer_ip, parsed.udp_source_port)),
            _ => None,
        };
        if let Some(target) = uplink_target {
            tracing::info!(%target, "OPV2 NACKs use the authenticated UDP uplink");
        }
        udp_socket.map(|socket| UdpSession {
            socket,
            session_id: udp_session_id,
            media_token,
            session_nonce: media_token.and(parsed.session_nonce),
            uplink_target,
        })
    } else {
        None
    };
    let mut info = parsed.info;
    if let Some(udp) = &udp {
        info.transport = if udp.media_token.is_some() {
            "tls+udp".to_string()
        } else {
            "udp".to_string()
        };
    } else if has_pairing {
        info.transport = "tls".to_string();
    } else {
        info.transport = "tcp".to_string();
    }
    Ok(OpenedSession {
        info,
        read_half,
        write_half,
        udp,
    })
}

/// Opens a session, stepping down AV1 -> HEVC -> H.264 when the host rejects
/// the requested codec (an older host does not know AV1, a Mac may have no
/// HEVC encoder, or the operator pinned the host to H.264).
pub(super) async fn open_with_fallback(
    address: &str,
    request: &StreamRequest,
    pairing: Option<&PairingAttempt<'_>>,
    client_id: &str,
) -> Result<OpenedSession, String> {
    let mut key = pairing.map(|pairing| pairing.key.clone());
    let mut allow_legacy = pairing.is_some_and(|pairing| pairing.allow_legacy);
    let pin = pairing.and_then(|pairing| pairing.pin);
    let mut attempt = *request;
    loop {
        let attempt_pairing = key.as_ref().map(|key| PairingAttempt {
            key,
            pin,
            allow_legacy,
        });
        match open_session(address, &attempt, attempt_pairing.as_ref(), client_id).await {
            Ok(session) => return Ok(session),
            Err(OpenFailure::Unsupported(new_key)) => {
                if let Some(new_key) = new_key {
                    // The PIN was consumed by the OPA2 enrolment. Retry with the
                    // long-term token, not with the PIN.
                    key = Some(new_key);
                    allow_legacy = false;
                }
                let offered = attempt
                    .codec_mask
                    .unwrap_or_else(|| Codec::from_wire(attempt.codec).map_or(0, Codec::mask_bit));
                let Some((codec, mask)) = codec::fallback_after_reject(offered, attempt.codec)
                else {
                    return Err("the host rejected the stream request".to_string());
                };
                tracing::info!(
                    %address,
                    rejected = codec_name(attempt.codec),
                    retry = codec_name(codec),
                    "host rejected the codec; retrying"
                );
                attempt = StreamRequest {
                    codec,
                    codec_mask: Some(mask),
                    ..attempt
                };
            }
            Err(OpenFailure::LegacyRequired) => {
                return Err(legacy_pairing_required_message(address));
            }
            Err(OpenFailure::Message(message)) => return Err(message),
        }
    }
}
