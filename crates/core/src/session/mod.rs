//! Sessions: mutual TLS 1.3 bound to device identity keys, and the per-session
//! secrets taken from the TLS exporter.
//!
//! Core stays sans-IO: it builds the rustls configurations; the host app runs
//! them over its sockets (tokio-rustls, or the platform's own plumbing around
//! the same configs).
//!
//! - Both sides present their identity certificate. `PeerVerification::Trusted`
//!   accepts only keys the trust store knows; `AnyKeyForPairing` is for the one
//!   connection that carries a pairing exchange.
//! - After the handshake, [`pairing_channel_binding`] gives the value the
//!   pairing transcript binds to, and [`session_keys`] gives the media secret
//!   and nonce. They feed the existing `oyna-transport` constructors
//!   (`MediaCipher::from_session(&keys.media_secret, &keys.nonce)` and the
//!   sender, receiver and uplink `*_session` variants) in place of the pairing
//!   token and the host-chosen nonce. A new connection means a new secret, so
//!   recordings of old sessions stay sealed if a device is later stolen.

mod der;
mod legacy;
mod resumption;
mod stream;
mod verify;

use std::fmt;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::version::TLS13;
use rustls::{ClientConfig, ConnectionCommon, ServerConfig, SideData};

use crate::identity::{Identity, PUBLIC_KEY_LEN};
use crate::pairing::EXPORTER_LABEL;
pub use resumption::{ExportedServerTicket, RESUMPTION_CAPACITY, Resumption, TICKET_LIFETIME};
pub use stream::{SessionRole, StreamSession};
pub use verify::{PeerPolicy, PeerVerification};

/// Builds the old pinned-code client configuration, for the long-code upgrade.
pub use legacy::{LEGACY_SERVER_NAME, client_config as legacy_client_config};

/// The server name clients present for a normal session; it only satisfies the
/// TLS API, because the identity key is what gets checked. A host also reads it
/// from the ClientHello to tell sessions from pairings and from old pinned-code
/// clients.
pub const SERVER_NAME: &str = "oyna-device";
/// The server name for the connection that carries a pairing exchange.
pub const PAIRING_SERVER_NAME: &str = "oyna-pairing";
/// The server name for a one-off request from a device outside the group.
/// The host accepts any well-formed key on this name and asks its person.
pub const ONCE_SERVER_NAME: &str = "oyna-once";
/// The server name for a Drop from a device in the trust store (task 29).
pub const DROP_SERVER_NAME: &str = "oyna-drop";
/// The server name for a Drop from anyone, served only while the person has
/// opened this device to everyone nearby (task 29).
pub const DROP_NEARBY_SERVER_NAME: &str = "oyna-drop-nearby";

const MEDIA_LABEL: &str = "oyna-media-v1";
/// Prefix for a per-stream media label; the stream id byte is appended.
const STREAM_LABEL: &[u8] = b"oyna opv2 stream";
const UPGRADE_LABEL: &str = "oyna-upgrade-v1";
/// Length of the per-session nonce handed to the transport.
pub const SESSION_NONCE_LEN: usize = 16;

/// Why a session could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("TLS: {0}")]
    Tls(#[from] rustls::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// The peer presented no device certificate, or more than one.
    #[error("the connection did not present one device identity")]
    NoPeerIdentity,
    /// [`verify_peer`] refused the key the peer proved it holds.
    ///
    /// This is also how a resumed connection fails when the peer was revoked
    /// between the two connections: rustls does not re-run its verifier on
    /// resumption, so the check has to be made here, after the handshake.
    #[error("the peer's identity key is not trusted")]
    UntrustedPeer,
}

/// Per-session secrets from the TLS exporter. Both ends get the same values for
/// the same connection, and different values for every other connection.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionKeys {
    /// Takes the place of the pairing token in the transport's key derivation.
    pub media_secret: [u8; 32],
    /// Takes the place of the host-chosen session nonce.
    pub nonce: [u8; SESSION_NONCE_LEN],
}

impl fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionKeys").finish_non_exhaustive()
    }
}

/// The server side of a connection.
///
/// The configuration remembers no session state, so every connection is a full
/// handshake. Use [`server_config_with`] to let trusted devices resume.
pub fn server_config(
    identity: &Arc<Identity>,
    peers: PeerVerification,
) -> Result<Arc<ServerConfig>, SessionError> {
    server_config_with(identity, peers, &Resumption::new())
}

/// Trusted TLS settings prepared once when a device opens. Rustls requires
/// the same verifier and credential resolver instances to resume a client.
/// The policy reads live trust on each handshake, including resumptions.
#[derive(Debug)]
pub struct TrustedSessionConfigs {
    identity: Arc<Identity>,
    peers: PeerVerification,
    client: Arc<ClientConfig>,
    server: Arc<ServerConfig>,
}

impl TrustedSessionConfigs {
    /// Bind both roles to the same device, policy and runtime ticket stores.
    pub fn new(
        identity: Arc<Identity>,
        policy: Arc<dyn PeerPolicy>,
        resumption: &Resumption,
    ) -> Result<Self, SessionError> {
        let peers = PeerVerification::Trusted(policy);
        Ok(Self {
            client: client_config_with(&identity, peers.clone(), resumption)?,
            server: server_config_with(&identity, peers.clone(), resumption)?,
            identity,
            peers,
        })
    }

    /// Trusted viewer connections only.
    #[must_use]
    pub fn client(&self) -> Arc<ClientConfig> {
        Arc::clone(&self.client)
    }

    /// Trusted host connections only.
    #[must_use]
    pub fn server(&self) -> Arc<ServerConfig> {
        Arc::clone(&self.server)
    }
}

/// The server side of a connection, resuming with the tickets in `resumption`.
///
/// Only TLS 1.3 is offered, the tickets are stateful (so single use) and
/// 0-RTT stays off (`ServerConfig::max_early_data_size` is left at zero).
pub fn server_config_with(
    identity: &Arc<Identity>,
    peers: PeerVerification,
    resumption: &Resumption,
) -> Result<Arc<ServerConfig>, SessionError> {
    let mut config = ServerConfig::builder_with_provider(verify::provider())
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(verify::Verifier::new(peers)))
        .with_cert_resolver(Arc::new(verify::Credentials::new(identity)));
    config.session_storage = resumption.server();
    Ok(Arc::new(config))
}

/// The client side of a connection; connect with [`server_name`].
///
/// The configuration remembers no tickets, so every connection is a full
/// handshake. Use [`client_config_with`] to resume a host's sessions.
pub fn client_config(
    identity: &Arc<Identity>,
    peers: PeerVerification,
) -> Result<Arc<ClientConfig>, SessionError> {
    client_config_with(identity, peers, &Resumption::new())
}

/// The client side of a connection, resuming with the tickets in `resumption`.
///
/// Rustls offers `psk_dhe_ke` only and early data stays disabled, so a resumed
/// session keeps forward secrecy and has no replayable 0-RTT flight.
pub fn client_config_with(
    identity: &Arc<Identity>,
    peers: PeerVerification,
    resumption: &Resumption,
) -> Result<Arc<ClientConfig>, SessionError> {
    let mut config = ClientConfig::builder_with_provider(verify::provider())
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verify::Verifier::new(peers)))
        .with_client_cert_resolver(Arc::new(verify::Credentials::new(identity)));
    config.resumption = resumption.client();
    Ok(Arc::new(config))
}

/// The identity key the peer proved it holds, re-checked against `peers`.
///
/// Call it after **every** handshake, including a resumed one. Rustls re-runs
/// its certificate verifier on a fresh handshake but deliberately not on a
/// resumed one ("resumption is a continuation of the previous session in terms
/// of security policy"), so a device revoked between two connections would
/// otherwise keep resuming. The certificate chain itself is restored from the
/// ticket on both sides, so the key is available either way.
///
/// # Errors
///
/// [`SessionError::NoPeerIdentity`] when the connection carries no single
/// device certificate, and [`SessionError::UntrustedPeer`] when the policy does
/// not trust the key it proves.
pub fn verify_peer<D: SideData>(
    connection: &ConnectionCommon<D>,
    peers: &PeerVerification,
) -> Result<[u8; PUBLIC_KEY_LEN], SessionError> {
    let key =
        peer_public_key(connection.peer_certificates()).ok_or(SessionError::NoPeerIdentity)?;
    match peers {
        PeerVerification::AnyKeyForPairing => Ok(key),
        PeerVerification::Trusted(policy) if policy.is_trusted(&key) => Ok(key),
        PeerVerification::Trusted(_) => Err(SessionError::UntrustedPeer),
    }
}

/// The name to connect with for a session.
#[must_use]
pub fn server_name() -> ServerName<'static> {
    ServerName::try_from(SERVER_NAME).unwrap_or_else(|_| unreachable!("constant is a valid name"))
}

/// The name to connect with for a pairing.
#[must_use]
pub fn pairing_server_name() -> ServerName<'static> {
    ServerName::try_from(PAIRING_SERVER_NAME)
        .unwrap_or_else(|_| unreachable!("constant is a valid name"))
}

/// The name to connect with for a one-off access request.
#[must_use]
pub fn once_server_name() -> ServerName<'static> {
    ServerName::try_from(ONCE_SERVER_NAME)
        .unwrap_or_else(|_| unreachable!("constant is a valid name"))
}

/// The name to connect with for a Drop: to a trusted device, or to anyone
/// `nearby` who opened theirs.
#[must_use]
pub fn drop_server_name(nearby: bool) -> ServerName<'static> {
    let name = if nearby {
        DROP_NEARBY_SERVER_NAME
    } else {
        DROP_SERVER_NAME
    };
    ServerName::try_from(name).unwrap_or_else(|_| unreachable!("constant is a valid name"))
}

/// The identity key the peer proved it holds, from the connection's
/// `peer_certificates()`.
#[must_use]
pub fn peer_public_key(
    certificates: Option<&[CertificateDer<'_>]>,
) -> Option<[u8; PUBLIC_KEY_LEN]> {
    match certificates? {
        [only] => der::ed25519_public_key(only),
        _ => None,
    }
}

fn export<D: SideData, const N: usize>(
    connection: &ConnectionCommon<D>,
    label: &str,
) -> Result<[u8; N], SessionError> {
    Ok(connection.export_keying_material([0u8; N], label.as_bytes(), None)?)
}

fn export_label<D: SideData, const N: usize>(
    connection: &ConnectionCommon<D>,
    label: &[u8],
) -> Result<[u8; N], SessionError> {
    Ok(connection.export_keying_material([0u8; N], label, None)?)
}

/// The value both ends feed to [`PairingSession`](crate::PairingSession) as
/// the channel binding. Call it once the handshake is complete.
pub fn pairing_channel_binding<D: SideData>(
    connection: &ConnectionCommon<D>,
) -> Result<[u8; 32], SessionError> {
    export(connection, EXPORTER_LABEL)
}

/// The binding for the long-code upgrade exchange, which runs on the pinned
/// channel of the old pairing rather than on a core-built connection.
pub fn upgrade_channel_binding<D: SideData>(
    connection: &ConnectionCommon<D>,
) -> Result<[u8; 32], SessionError> {
    export(connection, UPGRADE_LABEL)
}

/// The media secret and nonce for this connection. Call it once the handshake
/// is complete.
pub fn session_keys<D: SideData>(
    connection: &ConnectionCommon<D>,
) -> Result<SessionKeys, SessionError> {
    let material: [u8; 32 + SESSION_NONCE_LEN] = export(connection, MEDIA_LABEL)?;
    let mut media_secret = [0u8; 32];
    let mut nonce = [0u8; SESSION_NONCE_LEN];
    media_secret.copy_from_slice(&material[..32]);
    nonce.copy_from_slice(&material[32..]);
    Ok(SessionKeys {
        media_secret,
        nonce,
    })
}

/// The media secret and nonce for one extra display stream (plan 16 MD1).
///
/// The label is `"oyna opv2 stream"` followed by the stream id byte, so stream
/// 1 and stream 2 of the same session get unrelated secrets. Stream 0 must use
/// [`session_keys`] (the session's own label); passing 0 here is refused.
///
/// # Errors
///
/// [`SessionError::Tls`] when the handshake is not complete, and
/// [`SessionError::Io`] with an invalid stream id.
pub fn stream_session_keys<D: SideData>(
    connection: &ConnectionCommon<D>,
    stream_id: u8,
) -> Result<SessionKeys, SessionError> {
    if !(1..=3).contains(&stream_id) {
        return Err(SessionError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "extra stream id must be 1..=3; stream 0 is the session itself",
        )));
    }
    let mut label = [0u8; STREAM_LABEL.len() + 1];
    label[..STREAM_LABEL.len()].copy_from_slice(STREAM_LABEL);
    label[STREAM_LABEL.len()] = stream_id;
    let material: [u8; 32 + SESSION_NONCE_LEN] = export_label(connection, &label)?;
    let mut media_secret = [0u8; 32];
    let mut nonce = [0u8; SESSION_NONCE_LEN];
    media_secret.copy_from_slice(&material[..32]);
    nonce.copy_from_slice(&material[32..]);
    Ok(SessionKeys {
        media_secret,
        nonce,
    })
}

#[cfg(test)]
mod tests;
