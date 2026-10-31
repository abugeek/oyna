//! Shared OrchardPane core: who a device is, whether it is trusted, and what
//! it may do.
//!
//! Phase 0 builds this up in layers. This first layer is the device identity
//! and the [`KeyStore`] the native apps implement; pairing, the trust store and
//! sessions follow. See `docs/design/phase-0-core-and-trust.md`.

mod error;
mod identity;
mod keystore;
mod pairing;
mod trust;

pub mod testing;

pub use error::Error;
pub use identity::{verify, DeviceId, Identity, DEVICE_ID_LEN, PUBLIC_KEY_LEN, SIGNATURE_LEN};
pub use keystore::{KeyStore, KeyStoreError};
pub use pairing::{
    Confirmation, Emblem, GateError, Message, OfferGate, PairedPeer, PairingError, PairingSession,
    CODE_DIGITS, EMBLEM_SEED_LEN, EXPORTER_LABEL, LOCKOUT, MAX_NAME_LEN, MAX_REJECTIONS,
    OFFER_LIFETIME,
};
pub use trust::{
    Approval, ApprovalRequest, DeviceEvent, DeviceKind, Permissions, Platform, RecordBody,
    SignedRecord, StoreMode, TrustError, TrustStore, TrustedDevice, APPROVAL_LIFETIME,
};
