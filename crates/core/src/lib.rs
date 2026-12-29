//! Shared Oyna core: who a device is, whether it is trusted, and what
//! it may do.
//!
//! Phase 0 builds this up in layers. This first layer is the device identity
//! and the [`KeyStore`] the native apps implement; pairing, the trust store and
//! sessions follow. See `docs/design/phase-0-core-and-trust.md`.

pub mod advertising;
pub mod features;
pub mod history;
pub mod name;

mod error;
mod identity;
mod keystore;
mod pairing;
mod session;
mod trust;
mod upgrade;

pub mod testing;
pub mod wake;

pub use advertising::{
    ADVERTISING_FILE, ADVERTISING_KEY_LEN, AdvertisingKey, BEACON_LEN, DROP_SERVICE, DropAdvert,
    LABEL_LEN, RID_LEN, Rid, beacon_for_key, beacon_matches, beacon_time_left, is_beacon,
    label_for_rid, neutral_label, resolve as resolve_rid, rid_for_key, rid_from_hex, rid_hex,
    rid_matches, utc_day,
};
pub use error::Error;
pub use features::{Access, Feature, FeatureContext, FeatureSwitches, Reach, access};
pub use identity::{DEVICE_ID_LEN, DeviceId, Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify};
pub use keystore::{KeyStore, KeyStoreError};
pub use name::{
    DEVICE_NAME_FILE, NameUpdate, TierUpgradeAccept, TierUpgradeRequest, has_chosen_name,
    load_device_name, save_device_name,
};
pub use pairing::{
    CODE_DIGITS, Confirmation, EMBLEM_SEED_LEN, EXPORTER_LABEL, Emblem, GateError, KEY_TAG_LEN,
    LOCKOUT, MAX_ADDRESSES, MAX_NAME_LEN, MAX_REJECTIONS, Message, OFFER_ID_LEN, OFFER_LIFETIME,
    OfferGate, PairedPeer, PairingError, PairingSession, PairingTier, QrMatrix, ROTATION_GRACE,
    ROTATION_INTERVAL, SCAN_DEFAULT_SCHEME, SCAN_PAYLOAD_VERSION, SCAN_PROOF_LEN, SECRET_LEN,
    ScanOfferManager, ScanPayload, ScanSecret, compute_key_tag, compute_scan_proof, verify_key_tag,
    verify_scan_proof,
};
pub use session::{
    DROP_NEARBY_SERVER_NAME, DROP_SERVER_NAME, ExportedServerTicket, LEGACY_SERVER_NAME,
    ONCE_SERVER_NAME, PAIRING_SERVER_NAME, PeerPolicy, PeerVerification, RESUMPTION_CAPACITY,
    Resumption, SERVER_NAME, SESSION_NONCE_LEN, SessionError, SessionKeys, SessionRole,
    StreamSession, TICKET_LIFETIME, TrustedSessionConfigs, client_config, client_config_with,
    drop_server_name, legacy_client_config, once_server_name, pairing_channel_binding,
    pairing_server_name, peer_public_key, server_config, server_config_with, server_name,
    session_keys, stream_session_keys, upgrade_channel_binding, verify_peer,
};
pub use trust::{
    APPROVAL_LIFETIME, Approval, ApprovalRequest, ApprovalSummary, DeviceEvent, DeviceKind,
    MY_DEVICES_REVIEW_AFTER, MY_DEVICES_SOFT_CAP, ONCE_LIFETIME, ONCE_RECONNECT_GRACE,
    ONCE_START_WINDOW, Permissions, Platform, RecordBody, SignedRecord, TrustError, TrustStore,
    TrustedDevice, WakeDetails, WakeInterface, lock_trust,
};
pub use upgrade::{UpgradeChannel, UpgradeHello, UpgradeRole, certificate_fingerprint};
