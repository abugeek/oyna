//! Shared Oyna core: who a device is, whether it is trusted, and what
//! it may do.
//!
//! Phase 0 builds this up in layers. This first layer is the device identity
//! and the [`KeyStore`] the native apps implement; pairing, the trust store and
//! sessions follow. See `docs/design/phase-0-core-and-trust.md`.

pub mod advertising;

mod error;
mod identity;
mod keystore;
mod pairing;
mod session;
mod trust;
mod upgrade;

pub mod testing;

pub use advertising::{
    ADVERTISING_FILE, ADVERTISING_KEY_LEN, AdvertisingKey, LABEL_LEN, RID_LEN, Rid, label_for_rid,
    neutral_label, resolve as resolve_rid, rid_for_key, rid_from_hex, rid_hex, rid_matches,
    utc_day,
};
pub use error::Error;
pub use identity::{DEVICE_ID_LEN, DeviceId, Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify};
pub use keystore::{KeyStore, KeyStoreError};
pub use pairing::{
    CODE_DIGITS, Confirmation, EMBLEM_SEED_LEN, EXPORTER_LABEL, Emblem, GateError, LOCKOUT,
    MAX_NAME_LEN, MAX_REJECTIONS, Message, OFFER_LIFETIME, OfferGate, PairedPeer, PairingError,
    PairingSession,
};
pub use session::{
    LEGACY_SERVER_NAME, ONCE_SERVER_NAME, PAIRING_SERVER_NAME, PeerPolicy, PeerVerification,
    RESUMPTION_CAPACITY, Resumption, SERVER_NAME, SESSION_NONCE_LEN, SessionError, SessionKeys,
    SessionRole, StreamSession, TICKET_LIFETIME, client_config, client_config_with,
    legacy_client_config, once_server_name, pairing_channel_binding, pairing_server_name,
    peer_public_key, server_config, server_config_with, server_name, session_keys,
    stream_session_keys, upgrade_channel_binding, verify_peer,
};
pub use trust::{
    APPROVAL_LIFETIME, Approval, ApprovalRequest, DeviceEvent, DeviceKind, Permissions, Platform,
    RecordBody, SignedRecord, StoreMode, TrustError, TrustStore, TrustedDevice, WakeDetails,
    WakeInterface,
};
pub use upgrade::{UpgradeChannel, UpgradeHello, UpgradeRole, certificate_fingerprint};
