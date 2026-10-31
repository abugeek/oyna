//! Runs the core's identity, pairing and trust over real connections.
//!
//! `orchardpane-core` is sans-IO. This crate is the tokio side that the Windows
//! host and the desktop viewer share:
//!
//! - [`DeviceRuntime`] opens a device's identity and trust store.
//! - [`HostAcceptor`] takes a TCP connection and works out from the TLS
//!   ClientHello what it is: a **session** from a trusted device (mutual TLS
//!   bound to identity keys), a **pairing** (commit, reveal, compare), or an
//!   old **pinned-code** client (`OPA1`, upgraded to identities with `OPA2`).
//! - [`connect_session`], [`pair_with`] and [`connect_legacy`] are the viewer
//!   side of each.
//!
//! The session's media secret comes from the TLS exporter and replaces the
//! pairing token in the transport's key derivation; see `orchardpane-core`.

mod approval;
mod frame;
mod host;
#[cfg(windows)]
mod keystore_windows;
mod runtime;
mod viewer;

#[cfg(test)]
mod tests;

use orchardpane_core::{GateError, PairingError, SessionError, TrustError};

pub use approval::{default_approval_permissions, ApprovalHub};
pub use host::{Accepted, HostAcceptor, LegacyAccepted, OneOffAccepted, SessionAccepted};
#[cfg(windows)]
pub use keystore_windows::DpapiKeyStore;
pub use runtime::{DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest};
pub use viewer::{connect_legacy, connect_once, connect_session, pair_with, SessionSecrets};

/// Why a connection was refused or failed.
#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS: {0}")]
    Tls(#[from] rustls::Error),
    #[error("device identity: {0}")]
    Identity(#[from] orchardpane_core::Error),
    #[error("pairing: {0}")]
    Pairing(#[from] PairingError),
    #[error("trust: {0}")]
    Trust(#[from] TrustError),
    #[error("session: {0}")]
    Session(#[from] SessionError),
    #[error("pairing offer: {0}")]
    Offer(#[from] GateError),
    #[error("pinned-code handshake: {0}")]
    Legacy(#[from] orchardpane_pairing::PairingError),
    #[error("no pairing offer is open on this device")]
    NoOffer,
    #[error("the pairing was declined")]
    Declined,
    #[error("the peer's TLS identity does not match the key in its pairing messages")]
    IdentityMismatch,
    #[error("the device is not allowed to view this screen")]
    NotPermitted,
    #[error("this host does not accept connections for that name")]
    UnknownName,
    #[error("the exchange timed out")]
    Timeout,
    #[error("protocol error: {0}")]
    Protocol(&'static str),
}
