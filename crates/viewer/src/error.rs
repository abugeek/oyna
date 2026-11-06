//! Why a connection or a session command failed.
//!
//! The variants are the kinds a shell has to tell apart, not the messages a
//! person reads. `Display` keeps the words the Tauri client already produces
//! (`refused`, `rejected`, `timed out`), so `ui/src/lib/connectError.ts`
//! recognises a viewer error after a shell passes `to_string()` through.
//!
//! Errors are deliberately not `Clone`: the connect variant carries the
//! operating system's own error.

use std::io;

/// Why the host refused the session in its `helloAck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    /// Another viewer owns the host, or the host person declined.
    Busy,
    /// The host could not start a codec both sides offered. The connect path
    /// retries with the next codec before reporting this.
    Unsupported,
    /// The host called the request malformed.
    BadRequest,
    /// Another trusted client owns the host, but the requester may take over (Phase 2 D9 / SC3).
    InUse { holder: String },
    /// A status this build does not name.
    Unknown(u8),
}

impl Rejection {
    /// Map the `helloAck` status byte.
    #[must_use]
    pub fn from_status(status: u8) -> Self {
        match status {
            1 => Self::Busy,
            2 => Self::Unsupported,
            3 => Self::BadRequest,
            4 => Self::InUse {
                holder: "another device".to_string(),
            },
            other => Self::Unknown(other),
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => formatter.write_str("another viewer may already be streaming"),
            Self::Unsupported => {
                formatter.write_str("the host could not start the requested codec")
            }
            Self::BadRequest => formatter.write_str("the host rejected the request as malformed"),
            Self::InUse { holder } => {
                write!(formatter, "the host is in use by {holder}")
            }
            Self::Unknown(status) => {
                write!(formatter, "the host refused the session (status {status})")
            }
        }
    }
}

/// A viewer-side failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ViewerError {
    /// The TCP connection could not be opened.
    #[error("connect to {address}: {source}")]
    Connect {
        /// The address that was dialled.
        address: String,
        /// The operating system's reason.
        #[source]
        source: io::Error,
    },
    /// The host did not answer within the handshake budget.
    #[error("connect to {address}: timed out")]
    Timeout {
        /// The address that was dialled.
        address: String,
    },
    /// The host answered `hello` with a refusal.
    #[error("the host rejected the connection: {reason}")]
    Rejected {
        /// What the acknowledgement said.
        reason: Rejection,
    },
    /// The acknowledgement or a later handshake step was not what OYN1 says.
    #[error("handshake with {address}: {detail}")]
    Handshake {
        /// The address that was dialled.
        address: String,
        /// The unexpected bytes or state.
        detail: String,
    },
    /// TLS or device-identity authentication failed.
    #[error("authentication with {address}: {detail}")]
    Authentication {
        /// The address that was dialled.
        address: String,
        /// The identity, pairing or TLS reason.
        detail: String,
    },
    /// The caller asked for something this viewer cannot produce.
    #[error("invalid request: {detail}")]
    InvalidRequest {
        /// What was wrong with the request.
        detail: String,
    },
    /// The request needs a device identity this runtime does not have.
    #[error("this viewer has no device identity; {action} needs one")]
    NoIdentity {
        /// The action that needs an identity.
        action: &'static str,
    },
    /// Sending files was refused or failed.
    #[error("files: {reason}")]
    FileTransfer {
        /// Why the transfer could not start, or why it ended early.
        #[source]
        reason: crate::files::FileTransferError,
    },
}
