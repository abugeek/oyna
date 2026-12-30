//! Low-level TCP, TLS, cast-accept, and OYN2 UDP setup helpers for [super::ViewerRuntime].

use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use oyna_device::{
    Accepted, DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest,
    connect_legacy, connect_session,
};
use oyna_pairing::{PairingKey, open_paired};
use oyna_protocol::SESSION_NONCE_LEN;
use oyna_transport::Receiver;
use tokio::net::{TcpStream, UdpSocket};

use crate::error::ViewerError;
use crate::session::{BoxedStream, OpenedSession};

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const ONE_OFF_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(150);
const PINNED_TIMEOUT: Duration = Duration::from_secs(15);

/// A pre-connected standby session awaiting activation.
pub(super) struct PreconnectedEntry<T> {
    pub(super) request: super::ConnectRequest,
    pub(super) device: Option<Arc<DeviceRuntime>>,
    pub(super) session: T,
    pub(crate) created_at: std::time::Instant,
}

#[derive(Default)]
pub(crate) struct PreconnectPool {
    pub(super) state: std::sync::Mutex<Standby>,
}

#[derive(Default)]
pub(super) struct Standby {
    pub(super) ready: Option<PreconnectedEntry<OpenedSession>>,
    pub(super) pending: Option<PreconnectedEntry<tokio::sync::oneshot::Receiver<OpenedSession>>>,
    // Every superseding request advances the version, even with no listeners.
    pub(super) cancelled: tokio::sync::watch::Sender<()>,
}

pub(super) const STANDBY_TTL: Duration = Duration::from_secs(3);

impl<T> PreconnectedEntry<T> {
    pub(super) fn matches(
        &self,
        request: &super::ConnectRequest,
        device: Option<&Arc<DeviceRuntime>>,
    ) -> bool {
        self.created_at.elapsed() < STANDBY_TTL
            && self.request == *request
            && match (&self.device, device) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }
}

pub(super) static SHARED_PRECONNECT_POOL: std::sync::LazyLock<Arc<PreconnectPool>> =
    std::sync::LazyLock::new(|| Arc::new(PreconnectPool::default()));

impl std::fmt::Debug for PreconnectPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreconnectPool").finish_non_exhaustive()
    }
}

impl PreconnectPool {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, Standby> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn cancel(&self) {
        let mut state = self.lock();
        state.cancelled.send_replace(());
        state.ready = None;
        state.pending = None;
    }
}

pub(super) struct RejectPairingPrompt;

impl PairingPrompt for RejectPairingPrompt {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Reject })
    }
}

pub(super) async fn accept_cast_transport(
    acceptor: &HostAcceptor,
    stream: TcpStream,
    address: &str,
) -> Result<Connected, ViewerError> {
    let accepted = acceptor
        .accept(stream)
        .await
        .map_err(|error| ViewerError::Authentication {
            address: address.to_string(),
            detail: error.to_string(),
        })?;

    match accepted {
        Accepted::Session(session) => {
            let permissions = session.peer.permissions;
            if !permissions.contains(oyna_core::Permissions::VIEW) {
                return Err(ViewerError::Authentication {
                    address: address.to_string(),
                    detail: format!("peer {} is not authorized for viewing", session.peer.name),
                });
            }
            let peer_ip = session.stream.get_ref().0.peer_addr().ok().map(|p| p.ip());
            Ok(Connected {
                stream: Box::new(session.stream),
                peer_ip,
                host_key: Some(session.peer.public_key),
                media_token: Some(session.media_secret),
                media_nonce: Some(session.media_nonce),
                encrypted: true,
                tls_resumed: session.resumed,
            })
        }
        Accepted::OneOff(_) | Accepted::Paired(_) | Accepted::Legacy(_) | Accepted::Drop(_) => {
            Err(ViewerError::Authentication {
                address: address.to_string(),
                detail: "inbound cast requires a trusted device session".to_string(),
            })
        }
    }
}

/// A connected control stream plus what authentication derived.
pub(super) struct Connected {
    pub(super) stream: BoxedStream,
    /// Peer address before TLS, for the OYN2 punch.
    pub(super) peer_ip: Option<IpAddr>,
    /// The host's device key, when this is a mutually authenticated device
    /// session. It is what a `wake` capability is stored against.
    pub(super) host_key: Option<[u8; 32]>,
    /// Takes the pairing token's place in the media key derivation.
    pub(super) media_token: Option<[u8; 32]>,
    /// The exporter nonce for a device session.
    pub(super) media_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Whether the control stream is TLS.
    pub(super) encrypted: bool,
    /// Whether this session resumed via a TLS 1.3 session ticket.
    pub(super) tls_resumed: bool,
}

pub(super) enum OpenError {
    /// The host answered `unsupported`; another codec may work.
    Unsupported,
    Failed(ViewerError),
}

pub(super) async fn connect_tcp(address: &str) -> Result<TcpStream, ViewerError> {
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

pub(super) async fn connect_plain(address: &str) -> Result<Connected, ViewerError> {
    let stream = connect_tcp(address).await?;
    let peer_ip = stream.peer_addr().ok().map(|peer| peer.ip());
    Ok(Connected {
        stream: Box::new(stream),
        peer_ip,
        host_key: None,
        media_token: None,
        media_nonce: None,
        encrypted: false,
        tls_resumed: false,
    })
}

pub(super) async fn connect_device(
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
        tls_resumed: secrets.resumed,
    })
}

/// The long pairing code. With an identity, the exchange also upgrades the host
/// to a device, which is what the Tauri client does.
pub(super) async fn connect_pinned(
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
            tls_resumed: false,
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
        tls_resumed: false,
    })
}

/// A port and session id the host's OYN2 sender will talk to.
pub(super) fn new_session_id() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.subsec_nanos());
    (nanos ^ std::process::id().rotate_left(16)) | 1
}

/// Opens the client's media socket's return path through NATs and APs that drop
/// unsolicited datagrams. A host on the LAN needs no punch, and a failed one
/// must not stop the session: OYN2 will report its own trouble.
pub(super) async fn punch(socket: &UdpSocket, peer_ip: Option<IpAddr>, source_port: u16) {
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

pub(super) fn new_receiver(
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
pub(super) fn point_extent(reported: f32, fallback: u16) -> f32 {
    if reported.is_finite() && reported > 0.5 && reported < f32::from(u16::MAX) {
        reported.round()
    } else {
        f32::from(fallback)
    }
}
