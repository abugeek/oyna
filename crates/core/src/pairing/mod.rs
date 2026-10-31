//! Pairing: the first meeting of two devices, by commitment-based numeric
//! comparison. See `docs/design/phase-0-core-and-trust.md` section 2 and the
//! [`derive`] module for the exact construction.
//!
//! The state machine is sans-IO: it consumes and produces [`Message`]s and the
//! caller moves the bytes (inside the first TLS connection) and supplies time
//! to the [`OfferGate`].

mod derive;
mod gate;
mod message;
mod session;

pub use derive::{Confirmation, Emblem, CODE_DIGITS, EMBLEM_SEED_LEN, EXPORTER_LABEL};
pub use gate::{GateError, OfferGate, LOCKOUT, MAX_REJECTIONS, OFFER_LIFETIME};
pub(crate) use message::validate_name;
pub use message::{Message, MAX_NAME_LEN};
pub use session::{PairedPeer, PairingSession};

/// Why a pairing exchange failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PairingError {
    #[error("malformed pairing message: {0}")]
    Malformed(&'static str),
    #[error("unexpected pairing message")]
    UnexpectedMessage,
    #[error("the initiator's reveal does not match its commitment")]
    CommitmentMismatch,
    #[error("the peer's confirmation signature is invalid")]
    BadSignature,
    #[error("the typed code does not match")]
    WrongCode,
    #[error("the peer rejected the pairing")]
    PeerRejected,
    #[error("a device cannot pair with itself")]
    SelfPairing,
    #[error("the peer sent an unusable key")]
    InvalidKey,
    #[error("not ready for that step")]
    NotReady,
    #[error("the pairing exchange has already failed or finished")]
    Closed,
    #[error("cryptographic operation failed")]
    Crypto,
}
