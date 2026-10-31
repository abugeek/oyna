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
//!   and nonce. They feed the existing `orchardpane-transport` constructors
//!   (`MediaCipher::from_session(&keys.media_secret, &keys.nonce)` and the
//!   sender, receiver and uplink `*_session` variants) in place of the pairing
//!   token and the host-chosen nonce. A new connection means a new secret, so
//!   recordings of old sessions stay sealed if a device is later stolen.

mod der;
mod legacy;
mod stream;
mod verify;

use std::fmt;
use std::sync::Arc;

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::version::TLS13;
use rustls::{ClientConfig, ConnectionCommon, ServerConfig, SideData};

use crate::identity::{Identity, PUBLIC_KEY_LEN};
use crate::pairing::EXPORTER_LABEL;
pub use stream::{SessionRole, StreamSession};
pub use verify::{PeerPolicy, PeerVerification};

/// Builds the old pinned-code client configuration, for the long-code upgrade.
pub use legacy::{client_config as legacy_client_config, LEGACY_SERVER_NAME};

/// The server name clients present for a normal session; it only satisfies the
/// TLS API, because the identity key is what gets checked. A host also reads it
/// from the ClientHello to tell sessions from pairings and from old pinned-code
/// clients.
pub const SERVER_NAME: &str = "orchardpane-device";
/// The server name for the connection that carries a pairing exchange.
pub const PAIRING_SERVER_NAME: &str = "orchardpane-pairing";
/// The server name for a one-off request from a device outside the group.
/// The host accepts any well-formed key on this name and asks its person.
pub const ONCE_SERVER_NAME: &str = "orchardpane-once";

const MEDIA_LABEL: &str = "orchardpane-media-v1";
const UPGRADE_LABEL: &str = "orchardpane-upgrade-v1";
/// Length of the per-session nonce handed to the transport.
pub const SESSION_NONCE_LEN: usize = 16;

/// Why a session could not be set up.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("TLS: {0}")]
    Tls(#[from] rustls::Error),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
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
pub fn server_config(
    identity: &Arc<Identity>,
    peers: PeerVerification,
) -> Result<Arc<ServerConfig>, SessionError> {
    let config = ServerConfig::builder_with_provider(verify::provider())
        .with_protocol_versions(&[&TLS13])?
        .with_client_cert_verifier(Arc::new(verify::Verifier::new(peers)))
        .with_cert_resolver(Arc::new(verify::Credentials::new(identity)));
    Ok(Arc::new(config))
}

/// The client side of a connection; connect with [`server_name`].
pub fn client_config(
    identity: &Arc<Identity>,
    peers: PeerVerification,
) -> Result<Arc<ClientConfig>, SessionError> {
    let config = ClientConfig::builder_with_provider(verify::provider())
        .with_protocol_versions(&[&TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verify::Verifier::new(peers)))
        .with_client_cert_resolver(Arc::new(verify::Credentials::new(identity)));
    Ok(Arc::new(config))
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

#[cfg(test)]
mod tests;
