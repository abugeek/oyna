//! Opening a session: TCP, device TLS or a pinned pairing code, the OYN1 hello
//! exchange, codec fallback, and the OYN2 socket.
//!
//! The bytes are the Tauri client's bytes. `hello` is built by
//! [`oyna_protocol::Hello`] (the same encoder the hosts' tests pin), the codec
//! fallback ladder is `oyna_transport::codec::fallback_after_reject`, and a
//! refusal status maps to a [`ViewerError`] whose text the existing
//! `ui/src/lib/connectError.ts` still recognises.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oyna_device::{DeviceRuntime, connect_legacy, connect_once, connect_session};
use oyna_pairing::{PairingKey, open_paired};
use oyna_protocol::{
    ACK_STATUS_UNSUPPORTED, HELLO_FLAG_MATCH_REFRESH, HELLO_SESSION_KEYS, Hello, HelloAck,
    SESSION_NONCE_LEN, TYPE_ACK,
};
use oyna_transport::codec::{self, Codec, CodecSet};
use oyna_transport::{Receiver, UPLINK_NACK};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpStream, UdpSocket};

use crate::error::{Rejection, ViewerError};
use crate::resume::ResumePolicy;
use crate::session::{self, BoxedStream, OpenedSession, SessionHandle, UdpSession};
use crate::sink::{InputSpace, MediaTransport, SessionSink, StreamInfo};
use crate::tcp_reader::read_frame;

/// How long a TCP connection may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the host may take to answer `hello`.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// A one-off request may wait for a person to approve it on another device, so
/// it gets the approval lifetime instead of the normal budget.
const ONE_OFF_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(150);
/// How long the long-code TLS handshake may take, matching the Tauri client.
const PINNED_TIMEOUT: Duration = Duration::from_secs(15);

/// How the viewer authenticates the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// Plain OYN1: no TLS, no identity. Only a host that accepts anyone.
    Plain,
    /// Trusted-device TLS with this viewer's identity. Falls back to
    /// [`Auth::Plain`] when the host does not know the device, which is what
    /// the Tauri client does before the first pairing.
    Device,
    /// Mutual TLS with a host outside the trust store. The host may only let
    /// this watch.
    OneOff,
    /// The long pairing code, upgraded to identities when the host supports it.
    Pinned(PairingKey),
}

/// Which codecs the `hello` offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecRequest {
    /// Exactly one codec, no capability mask: the legacy hello the Tauri
    /// viewer sends today.
    Single(Codec),
    /// Offer a set; the host picks AV1, then HEVC, then H.264 by preference.
    Offer(CodecSet),
}

impl CodecRequest {
    /// The `(desired, mask)` the hello carries.
    fn hello_codecs(self) -> (u8, Option<u8>) {
        match self {
            Self::Single(codec) => (codec.wire_id(), None),
            Self::Offer(set) => {
                let (desired, mask) = codec::hello_codecs(set, None);
                (desired, Some(mask))
            }
        }
    }
}

/// Everything a shell decides before a session opens.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectRequest {
    /// Host name or address.
    pub host: String,
    /// Control port (5901 by default on both hosts).
    pub port: u16,
    /// How to authenticate the host.
    pub auth: Auth,
    /// What to ask the host to encode.
    pub codec: CodecRequest,
    /// Requested width in pixels.
    pub width: u16,
    /// Requested height in pixels.
    pub height: u16,
    /// Requested frame rate.
    pub fps: u16,
    /// Requested bitrate ceiling in kbps.
    pub bitrate_kbps: u32,
    /// Encoder quality hint, 0 for the host default, otherwise 50-95.
    pub quality: u8,
    /// Ask the host to switch its display refresh to the request.
    pub match_refresh: bool,
    /// Where to carry video.
    pub media: MediaTransport,
}

impl ConnectRequest {
    /// A request with the Tauri client's defaults: 1920x1080 at 60 fps and
    /// 20 Mbit/s, H.264 with no capability mask, video over TCP.
    #[must_use]
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            auth: Auth::Plain,
            codec: CodecRequest::Single(Codec::H264),
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 20_000,
            quality: 72,
            match_refresh: false,
            media: MediaTransport::Tcp,
        }
    }
}

/// The viewer's share of a session: an optional device identity, nothing else.
///
/// It holds no state between sessions, so one runtime can run several sessions
/// (one per window) and a shell can keep it for the process lifetime.
#[derive(Debug, Clone, Default)]
pub struct ViewerRuntime {
    device: Option<Arc<DeviceRuntime>>,
    resume: ResumePolicy,
}

impl ViewerRuntime {
    /// A viewer without an identity: only [`Auth::Plain`] and
    /// [`Auth::Pinned`] are possible, and pinned codes cannot be upgraded.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            device: None,
            resume: ResumePolicy::PLAN_18,
        }
    }

    /// A viewer with this device's identity and trust store.
    #[must_use]
    pub const fn with_device(device: Arc<DeviceRuntime>) -> Self {
        Self {
            device: Some(device),
            resume: ResumePolicy::PLAN_18,
        }
    }

    /// The same runtime with another resume policy.
    ///
    /// The default is plan 18's: 250 ms → 2 s, for up to 30 s. A shell that
    /// wants no automatic reconnect can pass a policy whose budget is shorter
    /// than its first delay, so the first wait is already over budget and the
    /// session closes on the drop.
    #[must_use]
    pub const fn with_resume_policy(mut self, resume: ResumePolicy) -> Self {
        self.resume = resume;
        self
    }

    /// How this runtime retries after a drop.
    #[must_use]
    pub const fn resume_policy(&self) -> ResumePolicy {
        self.resume
    }

    /// Open a session, completing the handshake before returning.
    ///
    /// A host that rejects the codec is retried with the next codec both sides
    /// understand, so the returned handle always has a live session. Every
    /// other refusal is an error; nothing is retried here, and the shell
    /// decides whether to try again — which is exactly what a *first* connect
    /// failure is.
    ///
    /// Once the session is open, the handle resumes by itself after a network
    /// blip (plan 18 part A): the request and the sink are kept, and
    /// [`crate::SessionSink::on_resume`] reports progress.
    ///
    /// # Errors
    ///
    /// Any [`ViewerError`]: the socket, the TLS identity, a refusal, or an
    /// acknowledgement that is not OYN1.
    pub async fn connect(
        &self,
        request: &ConnectRequest,
        sink: Arc<dyn SessionSink>,
    ) -> Result<SessionHandle, ViewerError> {
        let opened = self.open_session(request).await?;
        Ok(session::start(self.clone(), request.clone(), opened, sink))
    }

    /// The codec fallback ladder, once. The resumer calls it again on every
    /// attempt, with the caller's original request.
    pub(crate) async fn open_session(
        &self,
        request: &ConnectRequest,
    ) -> Result<OpenedSession, ViewerError> {
        let mut codec = request.codec;
        loop {
            match self.open(request, codec).await {
                Ok(opened) => return Ok(opened),
                Err(OpenError::Unsupported) => {
                    let (desired, mask) = codec.hello_codecs();
                    let offered = mask
                        .unwrap_or_else(|| Codec::from_wire(desired).map_or(0, Codec::mask_bit));
                    let Some((next, remaining)) = codec::fallback_after_reject(offered, desired)
                    else {
                        return Err(ViewerError::Rejected {
                            reason: Rejection::Unsupported,
                        });
                    };
                    tracing::info!(
                        rejected = desired,
                        retry = next,
                        "the host rejected the codec; retrying"
                    );
                    codec = CodecRequest::Offer(CodecSet::from_mask(remaining));
                }
                Err(OpenError::Failed(error)) => return Err(error),
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn open(
        &self,
        request: &ConnectRequest,
        codec: CodecRequest,
    ) -> Result<OpenedSession, OpenError> {
        let address = format!("{}:{}", request.host, request.port);
        let one_off = matches!(request.auth, Auth::OneOff);
        let connected = self
            .connect_transport(request, &address)
            .await
            .map_err(OpenError::Failed)?;
        let authenticated = connected.media_token.is_some();
        let peer_ip = connected.peer_ip;

        let (udp_socket, udp_port, session_id) = if request.media == MediaTransport::Udp {
            let socket = UdpSocket::bind(("0.0.0.0", 0))
                .await
                .map_err(|source| ViewerError::Connect {
                    address: address.clone(),
                    source,
                })
                .map_err(OpenError::Failed)?;
            let port = socket
                .local_addr()
                .map_err(|source| ViewerError::Connect {
                    address: address.clone(),
                    source,
                })
                .map_err(OpenError::Failed)?
                .port();
            (Some(socket), Some(port), new_session_id())
        } else {
            (None, None, 0)
        };

        let (mut read_half, mut write_half) = tokio::io::split(connected.stream);
        let (desired, mask) = codec.hello_codecs();
        let hello = Hello {
            version: 1,
            codec: desired,
            flags: (if authenticated && udp_port.is_some() {
                HELLO_SESSION_KEYS
            } else {
                0
            }) | (if request.match_refresh {
                HELLO_FLAG_MATCH_REFRESH
            } else {
                0
            }),
            width: request.width,
            height: request.height,
            fps: request.fps,
            bitrate_kbps: request.bitrate_kbps,
            // The Tauri client clamps the optional quality byte to 95.
            quality: request.quality.min(95),
            codec_mask: mask,
            udp_port,
            udp_session: udp_port.map(|_| session_id),
        };
        tracing::debug!(
            %address,
            codec = desired,
            mask,
            udp = udp_port.is_some(),
            "sending hello"
        );
        write_half
            .write_all(&hello.packet())
            .await
            .map_err(|source| ViewerError::Connect {
                address: address.clone(),
                source,
            })
            .map_err(OpenError::Failed)?;

        let budget = if one_off {
            ONE_OFF_HANDSHAKE_TIMEOUT
        } else {
            HANDSHAKE_TIMEOUT
        };
        let (header, payload) = tokio::time::timeout(budget, read_frame(&mut read_half))
            .await
            .map_err(|_| {
                OpenError::Failed(ViewerError::Handshake {
                    address: address.clone(),
                    detail: "the host did not answer the handshake".to_owned(),
                })
            })?
            .map_err(|error| {
                OpenError::Failed(ViewerError::Handshake {
                    address: address.clone(),
                    detail: error.to_string(),
                })
            })?;
        if header.raw_type != TYPE_ACK {
            return Err(OpenError::Failed(ViewerError::Handshake {
                address,
                detail: format!("expected hello ack, got packet type {}", header.raw_type),
            }));
        }
        // The host answers `unsupported` before the acknowledgement is worth
        // parsing, so the ladder can try the next codec.
        if payload.first() == Some(&ACK_STATUS_UNSUPPORTED) {
            return Err(OpenError::Unsupported);
        }
        let ack = HelloAck::decode(&payload).map_err(|error| {
            OpenError::Failed(ViewerError::Handshake {
                address: address.clone(),
                detail: error.to_string(),
            })
        })?;
        if ack.status != 0 {
            return Err(OpenError::Failed(ViewerError::Rejected {
                reason: Rejection::from_status(ack.status),
            }));
        }

        let codec = Codec::from_wire(ack.codec).ok_or_else(|| {
            OpenError::Failed(ViewerError::Handshake {
                address: address.clone(),
                detail: format!("the host chose an unknown codec {}", ack.codec),
            })
        })?;
        let input_space = match ack.input_space {
            0 => InputSpace::VideoPixels,
            1 => InputSpace::DesktopPoints,
            other => {
                return Err(OpenError::Failed(ViewerError::Handshake {
                    address: address.clone(),
                    detail: format!("the host sent an unknown input space {other}"),
                }));
            }
        };
        let media = if ack.transport == 1 && udp_socket.is_some() {
            MediaTransport::Udp
        } else {
            MediaTransport::Tcp
        };
        let info = StreamInfo {
            width: ack.width,
            height: ack.height,
            fps: ack.fps,
            codec,
            encrypted: connected.encrypted,
            media,
            display_id: ack.display_id,
            point_width: point_extent(ack.point_width, ack.width),
            point_height: point_extent(ack.point_height, ack.height),
            input_space,
            udp_source_port: ack.udp_source_port,
            uplink_nack: ack.uplink_flags & UPLINK_NACK != 0,
        };
        tracing::info!(
            %address,
            width = info.width,
            height = info.height,
            fps = info.fps,
            codec = codec.name(),
            transport = info.transport_name(),
            "session opened"
        );

        let udp = match (media, udp_socket) {
            (MediaTransport::Udp, Some(socket)) => {
                punch(&socket, peer_ip, ack.udp_source_port).await;
                let session_nonce = connected.media_nonce.or(ack.session_nonce);
                let receiver = new_receiver(session_id, connected.media_token, session_nonce)
                    .map_err(|error| {
                        OpenError::Failed(ViewerError::Handshake {
                            address: address.clone(),
                            detail: format!("media keys: {error}"),
                        })
                    })?;
                let uplink_target = match (connected.media_token.is_some(), peer_ip) {
                    (true, Some(ip)) if info.uplink_nack && ack.udp_source_port != 0 => {
                        Some(std::net::SocketAddr::new(ip, ack.udp_source_port))
                    }
                    _ => None,
                };
                if let Some(target) = uplink_target {
                    tracing::info!(%target, "OYN2 NACKs use the authenticated UDP uplink");
                }
                // Plan 10: the host seals InputAck with the same session key.
                let ack_opener = crate::input_udp::AckOpener::new(
                    session_id,
                    connected.media_token.as_ref(),
                    session_nonce.as_ref(),
                );
                Some(UdpSession {
                    socket,
                    receiver,
                    uplink_target,
                    ack_opener,
                })
            }
            _ => None,
        };

        Ok(OpenedSession {
            info,
            read_half,
            write_half,
            udp,
            device: self.device.clone(),
            host_key: connected.host_key,
        })
    }

    async fn connect_transport(
        &self,
        request: &ConnectRequest,
        address: &str,
    ) -> Result<Connected, ViewerError> {
        match &request.auth {
            Auth::Plain => connect_plain(address).await,
            Auth::Pinned(key) => connect_pinned(address, key, self.device.as_ref()).await,
            Auth::Device => {
                let Some(runtime) = self.device.as_ref() else {
                    return Err(ViewerError::NoIdentity {
                        action: "a trusted-device session",
                    });
                };
                match connect_device(address, runtime).await {
                    Ok(connected) => Ok(connected),
                    Err(device_error) => {
                        tracing::debug!(
                            error = %device_error,
                            "no device session; trying the plain protocol"
                        );
                        match connect_plain(address).await {
                            Ok(connected) => Ok(connected),
                            // A host that is asleep or unreachable fails both
                            // paths with a transport error. Reporting
                            // "authentication failed" would hide that, and
                            // wake-then-connect would treat it as permanent.
                            Err(plain_error)
                                if matches!(
                                    device_error,
                                    ViewerError::Connect { .. } | ViewerError::Timeout { .. }
                                ) =>
                            {
                                tracing::debug!(
                                    %plain_error,
                                    "the plain fallback failed too; reporting the transport error"
                                );
                                Err(device_error)
                            }
                            Err(plain_error) => Err(ViewerError::Authentication {
                                address: address.to_owned(),
                                detail: format!(
                                    "device session: {device_error}; plain: {plain_error}"
                                ),
                            }),
                        }
                    }
                }
            }
            Auth::OneOff => {
                let Some(runtime) = self.device.as_ref() else {
                    return Err(ViewerError::NoIdentity {
                        action: "one-off access",
                    });
                };
                let stream = connect_tcp(address).await?;
                let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
                let (tls, secrets) = connect_once(stream, runtime).await.map_err(|error| {
                    ViewerError::Authentication {
                        address: address.to_owned(),
                        detail: error.to_string(),
                    }
                })?;
                Ok(Connected {
                    stream: Box::new(tls),
                    peer_ip,
                    // A one-off host is not in the trust store, so its
                    // capabilities are never stored against a device record.
                    host_key: None,
                    media_token: Some(secrets.media_secret),
                    media_nonce: Some(secrets.media_nonce),
                    encrypted: true,
                })
            }
        }
    }
}

/// A connected control stream plus what authentication derived.
struct Connected {
    stream: BoxedStream,
    /// Peer address before TLS, for the OYN2 punch.
    peer_ip: Option<IpAddr>,
    /// The host's device key, when this is a mutually authenticated device
    /// session. It is what a `wake` capability is stored against.
    host_key: Option<[u8; 32]>,
    /// Takes the pairing token's place in the media key derivation.
    media_token: Option<[u8; 32]>,
    /// The exporter nonce for a device session.
    media_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Whether the control stream is TLS.
    encrypted: bool,
}

enum OpenError {
    /// The host answered `unsupported`; another codec may work.
    Unsupported,
    Failed(ViewerError),
}

async fn connect_tcp(address: &str) -> Result<TcpStream, ViewerError> {
    let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(address))
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|source| ViewerError::Connect {
            address: address.to_owned(),
            source,
        })?;
    stream
        .set_nodelay(true)
        .map_err(|source| ViewerError::Connect {
            address: address.to_owned(),
            source,
        })?;
    Ok(stream)
}

async fn connect_plain(address: &str) -> Result<Connected, ViewerError> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    Ok(Connected {
        stream: Box::new(stream),
        peer_ip,
        host_key: None,
        media_token: None,
        media_nonce: None,
        encrypted: false,
    })
}

async fn connect_device(
    address: &str,
    runtime: &Arc<DeviceRuntime>,
) -> Result<Connected, ViewerError> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    let (tls, secrets) =
        connect_session(stream, runtime)
            .await
            .map_err(|error| ViewerError::Authentication {
                address: address.to_owned(),
                detail: error.to_string(),
            })?;
    Ok(Connected {
        stream: Box::new(tls),
        peer_ip,
        host_key: Some(secrets.host_key),
        media_token: Some(secrets.media_secret),
        media_nonce: Some(secrets.media_nonce),
        encrypted: true,
    })
}

/// The long pairing code. With an identity, the exchange also upgrades the host
/// to a device, which is what the Tauri client does.
async fn connect_pinned(
    address: &str,
    key: &PairingKey,
    device: Option<&Arc<DeviceRuntime>>,
) -> Result<Connected, ViewerError> {
    if let Some(runtime) = device {
        // The upgrade path may need two connections (it probes `OPA2` before
        // falling back to the plain code), so it gets the handshake budget
        // rather than the single-handshake one.
        let (tls, upgraded) = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            connect_legacy(|| TcpStream::connect(address.to_owned()), key, runtime),
        )
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|error| ViewerError::Authentication {
            address: address.to_owned(),
            detail: error.to_string(),
        })?;
        if let Some(peer) = upgraded {
            tracing::info!(device = %peer.name, "long code upgraded to a device identity");
        } else {
            tracing::info!("paired with the long code; the host cannot upgrade yet");
        }
        let peer_ip = tls.get_ref().0.peer_addr().ok().map(|peer| peer.ip());
        return Ok(Connected {
            stream: Box::new(tls),
            peer_ip,
            host_key: None,
            media_token: Some(*key.token()),
            media_nonce: None,
            encrypted: true,
        });
    }

    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    let tls = tokio::time::timeout(PINNED_TIMEOUT, open_paired(stream, key))
        .await
        .map_err(|_| ViewerError::Timeout {
            address: address.to_owned(),
        })?
        .map_err(|error| ViewerError::Authentication {
            address: address.to_owned(),
            detail: error.to_string(),
        })?;
    Ok(Connected {
        stream: Box::new(tls),
        peer_ip,
        host_key: None,
        media_token: Some(*key.token()),
        media_nonce: None,
        encrypted: true,
    })
}

/// A port and session id the host's OYN2 sender will talk to.
fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

/// Opens the client's media socket's return path through NATs and APs that drop
/// unsolicited datagrams. A host on the LAN needs no punch, and a failed one
/// must not stop the session: OYN2 will report its own trouble.
async fn punch(socket: &UdpSocket, peer_ip: Option<IpAddr>, source_port: u16) {
    let (Some(ip), true) = (peer_ip, source_port != 0) else {
        return;
    };
    let target = std::net::SocketAddr::new(ip, source_port);
    for _ in 0..3 {
        if let Err(error) = socket.send_to(&[0u8], target).await {
            tracing::warn!(%error, %target, "UDP punch failed");
            return;
        }
    }
    tracing::info!(%target, "UDP punch sent from the media socket");
}

fn new_receiver(
    session_id: u32,
    token: Option<[u8; 32]>,
    nonce: Option<[u8; SESSION_NONCE_LEN]>,
) -> Result<Receiver, oyna_transport::CryptoError> {
    match (token, nonce) {
        (Some(token), Some(nonce)) => Receiver::with_session_keys(session_id, &token, &nonce),
        (Some(token), None) => Receiver::with_token(session_id, &token),
        (None, _) => Ok(Receiver::new(session_id)),
    }
}

/// `helloAck` carries the desktop size as `f32`; a legacy or zero value falls
/// back to the video size, as `StreamDescription` does.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn point_extent(reported: f32, fallback: u16) -> f32 {
    if reported.is_finite() && reported > 0.5 && reported < f32::from(u16::MAX) {
        reported.round()
    } else {
        f32::from(fallback)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_single_codec_hello_matches_the_tauri_fifteen_byte_payload() {
        let request = ConnectRequest::new("host", 5901);
        let (desired, mask) = request.codec.hello_codecs();
        let hello = Hello {
            version: 1,
            codec: desired,
            flags: 0,
            width: request.width,
            height: request.height,
            fps: request.fps,
            bitrate_kbps: request.bitrate_kbps,
            quality: request.quality,
            codec_mask: mask,
            udp_port: None,
            udp_session: None,
        };
        let payload = hello.encode_payload();
        // version 1, H.264, no flags, 1920x1080, 60 fps, 20000 kbps, quality 72.
        assert_eq!(
            payload,
            vec![
                0, 1, 1, 0, 0x07, 0x80, 0x04, 0x38, 0, 60, 0, 0, 0x4e, 0x20, 72
            ]
        );
        assert_eq!(hello.packet()[4], oyna_protocol::TYPE_HELLO);
    }

    #[test]
    fn an_offered_set_asks_for_av1_first_and_carries_the_mask() {
        let (desired, mask) = CodecRequest::Offer(CodecSet::ALL).hello_codecs();
        assert_eq!(desired, Codec::Av1.wire_id());
        assert_eq!(mask, Some(0b111));
    }

    #[test]
    fn a_zero_point_size_falls_back_to_the_video_size() {
        assert_eq!(point_extent(0.0, 1280), 1280.0);
        assert_eq!(point_extent(f32::NAN, 720), 720.0);
        assert_eq!(point_extent(2560.4, 1280), 2560.0);
    }
}
