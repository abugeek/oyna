//! UniFFI bindings of `orchardpane-core` for the native apps (Swift and Kotlin
//! now, C# later through `uniffi-bindgen-cs`).
//!
//! The surface is for the UI side only: who this device is, pairing, trust and
//! permissions. Everything crosses as plain values and byte strings; messages
//! are opaque `Vec<u8>` the app sends over its connection. Video and audio do
//! not go through here (see `docs/architecture.md`).
//!
//! Key storage is a foreign trait, [`PlatformKeyStore`], that each app
//! implements with Keychain, Android Keystore or Windows CNG/DPAPI.
// UniFFI's generated scaffolding is FFI and needs unsafe; the hand-written code
// below has none.
#![allow(unsafe_code)]
// UniFFI methods take their arguments by value, and the permission flags mirror the
// foreign-language API one to one.
#![allow(clippy::needless_pass_by_value, clippy::struct_excessive_bools)]

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use orchardpane_core as oc;

uniffi::setup_scaffolding!();

// ---- errors ----

/// Why a call failed. The message is meant for logs; the variant for the UI.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum CoreError {
    /// The person declined the unlock prompt.
    #[error("the unlock was declined")]
    Denied,
    #[error("key store: {0}")]
    KeyStore(String),
    #[error("pairing: {0}")]
    Pairing(String),
    #[error("trust: {0}")]
    Trust(String),
    /// No open offer, an expired one, or a lockout after too many rejections.
    #[error("offer: {0}")]
    Offer(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("internal error: {0}")]
    Internal(String),
}

fn trust_error(error: oc::TrustError) -> CoreError {
    match error {
        oc::TrustError::KeyStore(oc::KeyStoreError::Denied) => CoreError::Denied,
        other => CoreError::Trust(other.to_string()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> Result<MutexGuard<'_, T>, CoreError> {
    mutex
        .lock()
        .map_err(|_| CoreError::Internal("a lock was poisoned".into()))
}

fn key32(bytes: &[u8]) -> Result<[u8; 32], CoreError> {
    <[u8; 32]>::try_from(bytes)
        .map_err(|_| CoreError::InvalidArgument("a key must be 32 bytes".into()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

// ---- key store (implemented by the app) ----

/// Why the platform key store refused.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum KeyStoreFailure {
    #[error("key store unavailable: {detail}")]
    // Not `message`: that would clash with `Throwable.message` in Kotlin.
    Unavailable { detail: String },
    #[error("sealed data rejected")]
    Rejected,
    #[error("denied by the user")]
    Denied,
}

impl From<uniffi::UnexpectedUniFFICallbackError> for KeyStoreFailure {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unavailable {
            detail: error.reason,
        }
    }
}

/// The platform's hardware-backed wrapping key (Keychain / Android Keystore /
/// Windows CNG or DPAPI). `seal` and `unseal` must authenticate and encrypt.
#[uniffi::export(with_foreign)]
pub trait PlatformKeyStore: Send + Sync {
    fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure>;
    fn unseal(&self, sealed: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure>;
    /// Ask the person to unlock the device (passcode, biometrics, Windows
    /// Hello). `reason` is shown in the prompt. Headless hosts return success.
    fn authenticate(&self, reason: String) -> Result<(), KeyStoreFailure>;
}

struct KeyStoreAdapter(Arc<dyn PlatformKeyStore>);

impl std::fmt::Debug for KeyStoreAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyStoreAdapter").finish_non_exhaustive()
    }
}

impl From<KeyStoreFailure> for oc::KeyStoreError {
    fn from(failure: KeyStoreFailure) -> Self {
        match failure {
            KeyStoreFailure::Unavailable { detail } => Self::Unavailable(detail),
            KeyStoreFailure::Rejected => Self::Rejected,
            KeyStoreFailure::Denied => Self::Denied,
        }
    }
}

impl oc::KeyStore for KeyStoreAdapter {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, oc::KeyStoreError> {
        Ok(self.0.seal(plaintext.to_vec())?)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, oc::KeyStoreError> {
        Ok(self.0.unseal(sealed.to_vec())?)
    }

    fn authenticate(&self, reason: &str) -> Result<(), oc::KeyStoreError> {
        Ok(self.0.authenticate(reason.to_owned())?)
    }
}

// ---- plain values ----

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Platform {
    Unknown,
    Windows,
    MacOs,
    Ios,
    Android,
    Linux,
}

impl From<Platform> for oc::Platform {
    fn from(p: Platform) -> Self {
        match p {
            Platform::Unknown => Self::Unknown,
            Platform::Windows => Self::Windows,
            Platform::MacOs => Self::MacOs,
            Platform::Ios => Self::Ios,
            Platform::Android => Self::Android,
            Platform::Linux => Self::Linux,
        }
    }
}

impl From<oc::Platform> for Platform {
    fn from(p: oc::Platform) -> Self {
        match p {
            oc::Platform::Unknown => Self::Unknown,
            oc::Platform::Windows => Self::Windows,
            oc::Platform::MacOs => Self::MacOs,
            oc::Platform::Ios => Self::Ios,
            oc::Platform::Android => Self::Android,
            oc::Platform::Linux => Self::Linux,
        }
    }
}

/// Whether this installation is a person's own device or a shared room panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum StoreMode {
    Personal,
    Room,
}

/// Which trust relationship a pairing creates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceKind {
    Personal,
    Room,
}

impl From<oc::DeviceKind> for DeviceKind {
    fn from(k: oc::DeviceKind) -> Self {
        match k {
            oc::DeviceKind::Personal => Self::Personal,
            oc::DeviceKind::Room => Self::Room,
        }
    }
}

/// What a peer may do to or with this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
    pub clipboard: bool,
    pub files: bool,
    /// Room pairings only.
    pub cast: bool,
    /// Room pairings only.
    pub touch_back: bool,
}

impl From<Permissions> for oc::Permissions {
    fn from(p: Permissions) -> Self {
        [
            (p.view, oc::Permissions::VIEW),
            (p.control, oc::Permissions::CONTROL),
            (p.clipboard, oc::Permissions::CLIPBOARD),
            (p.files, oc::Permissions::FILES),
            (p.cast, oc::Permissions::CAST),
            (p.touch_back, oc::Permissions::TOUCH_BACK),
        ]
        .into_iter()
        .filter(|(set, _)| *set)
        .fold(Self::NONE, |acc, (_, bit)| acc.union(bit))
    }
}

impl From<oc::Permissions> for Permissions {
    fn from(p: oc::Permissions) -> Self {
        Self {
            view: p.contains(oc::Permissions::VIEW),
            control: p.contains(oc::Permissions::CONTROL),
            clipboard: p.contains(oc::Permissions::CLIPBOARD),
            files: p.contains(oc::Permissions::FILES),
            cast: p.contains(oc::Permissions::CAST),
            touch_back: p.contains(oc::Permissions::TOUCH_BACK),
        }
    }
}

/// This device.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DeviceInfo {
    pub public_key: Vec<u8>,
    pub device_id: Vec<u8>,
    pub name: String,
    pub platform: Platform,
}

/// A device this one trusts.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct TrustedDevice {
    pub public_key: Vec<u8>,
    pub device_id: Vec<u8>,
    pub name: String,
    pub platform: Platform,
    pub kind: DeviceKind,
    pub permissions: Permissions,
    /// Unix seconds.
    pub added_at: u64,
    /// Public key of the device that introduced or approved this one.
    pub introduced_by: Option<Vec<u8>>,
}

impl From<&oc::TrustedDevice> for TrustedDevice {
    fn from(d: &oc::TrustedDevice) -> Self {
        Self {
            public_key: d.public_key.to_vec(),
            device_id: d.device_id().as_bytes().to_vec(),
            name: d.name.clone(),
            platform: d.platform.into(),
            kind: d.kind.into(),
            permissions: d.permissions.into(),
            added_at: d.added_at,
            introduced_by: d.introduced_by.map(|k| k.to_vec()),
        }
    }
}

/// The two screens' shared secret: six digits and an emblem.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct Confirmation {
    pub digits: String,
    pub emblem_seed: Vec<u8>,
    /// Shape index (0..8) for each of the four emblem slots.
    pub emblem_shapes: Vec<u8>,
    /// Color index (0..8) for each of the four emblem slots.
    pub emblem_colors: Vec<u8>,
}

impl From<&oc::Confirmation> for Confirmation {
    fn from(c: &oc::Confirmation) -> Self {
        let emblem = oc::Emblem::from_seed(&c.emblem_seed);
        Self {
            digits: c.digits.clone(),
            emblem_seed: c.emblem_seed.to_vec(),
            emblem_shapes: emblem.shapes.to_vec(),
            emblem_colors: emblem.colors.to_vec(),
        }
    }
}

/// The device a pairing produced.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PairedPeer {
    pub public_key: Vec<u8>,
    pub device_id: Vec<u8>,
    pub name: String,
}

impl From<oc::PairedPeer> for PairedPeer {
    fn from(p: oc::PairedPeer) -> Self {
        Self {
            public_key: p.public_key.to_vec(),
            device_id: p.device_id.as_bytes().to_vec(),
            name: p.name,
        }
    }
}

/// Something to tell the person about.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceEvent {
    Paired {
        device_id: Vec<u8>,
    },
    /// "X was added by Y", with Undo.
    Introduced {
        device_id: Vec<u8>,
        introduced_by: Vec<u8>,
    },
    Revoked {
        device_id: Vec<u8>,
    },
}

impl From<oc::DeviceEvent> for DeviceEvent {
    fn from(e: oc::DeviceEvent) -> Self {
        match e {
            oc::DeviceEvent::Paired { device } => Self::Paired {
                device_id: device.as_bytes().to_vec(),
            },
            oc::DeviceEvent::Introduced {
                device,
                introduced_by,
            } => Self::Introduced {
                device_id: device.as_bytes().to_vec(),
                introduced_by: introduced_by.as_bytes().to_vec(),
            },
            oc::DeviceEvent::Revoked { device } => Self::Revoked {
                device_id: device.as_bytes().to_vec(),
            },
        }
    }
}

/// Which end of the pinned connection is speaking, for the long-code upgrade.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum UpgradeRole {
    Viewer,
    Host,
}

impl From<UpgradeRole> for oc::UpgradeRole {
    fn from(r: UpgradeRole) -> Self {
        match r {
            UpgradeRole::Viewer => Self::Viewer,
            UpgradeRole::Host => Self::Host,
        }
    }
}

/// Receives events as they happen (for the notice with Undo, and list refreshes).
#[uniffi::export(with_foreign)]
pub trait DeviceEventListener: Send + Sync {
    fn on_event(&self, event: DeviceEvent);
}

// ---- pairing ----

type SharedGate = Arc<Mutex<Option<oc::OfferGate>>>;

/// One pairing exchange. Messages are opaque bytes the app moves over the
/// connection (inside TLS); the core does no I/O.
#[derive(uniffi::Object)]
pub struct PairingHandle {
    identity: Arc<oc::Identity>,
    session: Mutex<oc::PairingSession>,
    /// The offer this exchange answers, on the device that was connected to.
    gate: SharedGate,
}

/// A started exchange and the first message to send.
#[derive(Debug, uniffi::Record)]
pub struct PairingStart {
    pub session: Arc<PairingHandle>,
    pub message: Vec<u8>,
}

impl PairingHandle {
    fn note_rejection(&self) {
        if let Ok(mut gate) = self.gate.lock() {
            if let Some(gate) = gate.as_mut() {
                gate.record_rejection(Instant::now());
            }
        }
    }

    fn pairing<T>(&self, result: Result<T, oc::PairingError>) -> Result<T, CoreError> {
        result.map_err(|error| {
            self.note_rejection();
            CoreError::Pairing(error.to_string())
        })
    }
}

#[uniffi::export]
impl PairingHandle {
    /// Feeds in a message from the peer; returns a message to send back, if any.
    pub fn handle_message(&self, message: Vec<u8>) -> Result<Option<Vec<u8>>, CoreError> {
        let message =
            oc::Message::decode(&message).map_err(|e| CoreError::Pairing(e.to_string()))?;
        let reply = lock(&self.session)?.handle(&self.identity, message);
        Ok(self.pairing(reply)?.map(|m| m.encode()))
    }

    /// The code and emblem to show, once the exchange has got that far.
    pub fn confirmation(&self) -> Result<Option<Confirmation>, CoreError> {
        Ok(lock(&self.session)?.confirmation().map(Confirmation::from))
    }

    /// The person tapped Yes on the compare screen.
    pub fn accept(&self) -> Result<Vec<u8>, CoreError> {
        let result = lock(&self.session)?.accept(&self.identity);
        Ok(self.pairing(result)?.encode())
    }

    /// This screen only shows the code; the person types it on the other device.
    pub fn show_only(&self) -> Result<Option<Vec<u8>>, CoreError> {
        let result = lock(&self.session)?.show_only(&self.identity);
        Ok(self.pairing(result)?.map(|m| m.encode()))
    }

    /// The person typed the code shown on the other device.
    pub fn enter_code(&self, digits: String) -> Result<Vec<u8>, CoreError> {
        let result = lock(&self.session)?.enter_code(&self.identity, &digits);
        Ok(self.pairing(result)?.encode())
    }

    /// The person said no. Returns the message to send.
    pub fn reject(&self) -> Result<Vec<u8>, CoreError> {
        let message = lock(&self.session)?.reject();
        self.note_rejection();
        Ok(message.encode())
    }

    /// The paired device, once both people have accepted.
    pub fn paired_peer(&self) -> Result<Option<PairedPeer>, CoreError> {
        Ok(lock(&self.session)?.paired_peer().map(PairedPeer::from))
    }
}

/// The emblem slots for a seed, for apps that draw it from a stored seed.
#[uniffi::export]
pub fn emblem_slots(seed: Vec<u8>) -> Result<Confirmation, CoreError> {
    let seed: [u8; oc::EMBLEM_SEED_LEN] = seed
        .try_into()
        .map_err(|_| CoreError::InvalidArgument("an emblem seed is 16 bytes".into()))?;
    let emblem = oc::Emblem::from_seed(&seed);
    Ok(Confirmation {
        digits: String::new(),
        emblem_seed: seed.to_vec(),
        emblem_shapes: emblem.shapes.to_vec(),
        emblem_colors: emblem.colors.to_vec(),
    })
}

/// The core's version, for logs and the compatibility handshake.
#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

// ---- the core ----

/// Identity, trust and pairing for one installation.
#[derive(uniffi::Object)]
pub struct Core {
    identity: Arc<oc::Identity>,
    trust: Mutex<oc::TrustStore>,
    offer: SharedGate,
    info: DeviceInfo,
    listener: Mutex<Option<Arc<dyn DeviceEventListener>>>,
}

impl Core {
    fn announce(&self, event: oc::DeviceEvent) -> DeviceEvent {
        let event = DeviceEvent::from(event);
        // Clone out of the lock so a slow listener never blocks the core.
        let listener = self.listener.lock().ok().and_then(|l| l.clone());
        if let Some(listener) = listener {
            listener.on_event(event.clone());
        }
        event
    }

    fn start(&self, session: oc::PairingSession, message: &oc::Message) -> PairingStart {
        PairingStart {
            session: Arc::new(PairingHandle {
                identity: Arc::clone(&self.identity),
                session: Mutex::new(session),
                gate: Arc::clone(&self.offer),
            }),
            message: message.encode(),
        }
    }
}

#[uniffi::export]
impl Core {
    /// Opens (or creates) this device's identity and trust store in `data_dir`.
    /// Key material is sealed through `key_store`; nothing secret is written in
    /// the clear.
    #[uniffi::constructor]
    pub fn new(
        key_store: Arc<dyn PlatformKeyStore>,
        data_dir: String,
        mode: StoreMode,
        device_name: String,
        platform: Platform,
    ) -> Result<Arc<Self>, CoreError> {
        let adapter: Arc<dyn oc::KeyStore> = Arc::new(KeyStoreAdapter(key_store));
        let dir = std::path::Path::new(&data_dir);
        let identity = oc::Identity::load_or_create(&*adapter, dir)
            .map_err(|e| CoreError::KeyStore(e.to_string()))?;
        let mode = match mode {
            StoreMode::Personal => oc::StoreMode::Personal,
            StoreMode::Room => oc::StoreMode::Room,
        };
        let trust =
            oc::TrustStore::load_or_create(&identity, mode, adapter, dir).map_err(trust_error)?;
        let info = DeviceInfo {
            public_key: identity.public_key().to_vec(),
            device_id: identity.device_id().as_bytes().to_vec(),
            name: device_name,
            platform,
        };
        Ok(Arc::new(Self {
            identity: Arc::new(identity),
            trust: Mutex::new(trust),
            offer: Arc::new(Mutex::new(None)),
            info,
            listener: Mutex::new(None),
        }))
    }

    pub fn this_device(&self) -> DeviceInfo {
        self.info.clone()
    }

    /// Replaces the event listener; `None` removes it.
    pub fn set_event_listener(
        &self,
        listener: Option<Arc<dyn DeviceEventListener>>,
    ) -> Result<(), CoreError> {
        *lock(&self.listener)? = listener;
        Ok(())
    }

    // -- queries --

    pub fn trusted_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(lock(&self.trust)?
            .devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    pub fn room_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(lock(&self.trust)?
            .room_devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    /// Whether `public_key` is trusted and holds every permission set in
    /// `permissions`.
    pub fn allows(&self, public_key: Vec<u8>, permissions: Permissions) -> Result<bool, CoreError> {
        Ok(lock(&self.trust)?.allows(&key32(&public_key)?, permissions.into()))
    }

    pub fn is_revoked(&self, public_key: Vec<u8>) -> Result<bool, CoreError> {
        Ok(lock(&self.trust)?.is_revoked(&key32(&public_key)?))
    }

    // -- pairing --

    /// Device that waits to be paired: opens an offer for 2 minutes. Returns
    /// its expiry, in Unix seconds.
    pub fn open_pairing_offer(&self) -> Result<u64, CoreError> {
        *lock(&self.offer)? = Some(oc::OfferGate::new(Instant::now()));
        Ok(now_secs() + oc::OFFER_LIFETIME.as_secs())
    }

    pub fn close_pairing_offer(&self) -> Result<(), CoreError> {
        *lock(&self.offer)? = None;
        Ok(())
    }

    /// Starts a pairing as the device that connected. `channel_binding` is the
    /// 32-byte TLS exporter value of the connection.
    pub fn begin_pairing_initiator(
        &self,
        channel_binding: Vec<u8>,
    ) -> Result<PairingStart, CoreError> {
        let (session, message) =
            oc::PairingSession::initiate(&self.identity, &self.info.name, key32(&channel_binding)?)
                .map_err(|e| CoreError::Pairing(e.to_string()))?;
        Ok(self.start(session, &message))
    }

    /// Starts a pairing as the device that was connected to, from the peer's
    /// first message. Needs an open, unexpired offer that is not locked out.
    pub fn begin_pairing_responder(
        &self,
        channel_binding: Vec<u8>,
        commit: Vec<u8>,
    ) -> Result<PairingStart, CoreError> {
        match lock(&self.offer)?.as_ref() {
            None => return Err(CoreError::Offer("no pairing offer is open".into())),
            Some(gate) => gate
                .check(Instant::now())
                .map_err(|e| CoreError::Offer(e.to_string()))?,
        }
        let commit = oc::Message::decode(&commit).map_err(|e| CoreError::Pairing(e.to_string()))?;
        let (session, message) = oc::PairingSession::respond(
            &self.identity,
            &self.info.name,
            key32(&channel_binding)?,
            commit,
        )
        .map_err(|e| {
            if let Ok(mut gate) = self.offer.lock() {
                if let Some(gate) = gate.as_mut() {
                    gate.record_rejection(Instant::now());
                }
            }
            CoreError::Pairing(e.to_string())
        })?;
        Ok(self.start(session, &message))
    }

    /// Stores the device a finished pairing produced. Asks the person to unlock
    /// first. `peer_platform` comes from the app's own knowledge of the peer.
    pub fn finish_pairing(
        &self,
        session: Arc<PairingHandle>,
        kind: DeviceKind,
        peer_platform: Platform,
    ) -> Result<DeviceEvent, CoreError> {
        let peer = lock(&session.session)?
            .paired_peer()
            .ok_or_else(|| CoreError::Pairing("the pairing is not complete".into()))?;
        let kind = match kind {
            DeviceKind::Personal => oc::DeviceKind::Personal,
            DeviceKind::Room => oc::DeviceKind::Room,
        };
        let event = lock(&self.trust)?
            .add_paired(&peer, peer_platform.into(), kind, now_secs())
            .map_err(trust_error)?;
        if let Some(gate) = lock(&self.offer)?.as_mut() {
            gate.consume();
        }
        Ok(self.announce(event))
    }

    // -- permissions and removal --

    pub fn set_permissions(
        &self,
        public_key: Vec<u8>,
        permissions: Permissions,
    ) -> Result<(), CoreError> {
        lock(&self.trust)?
            .set_permissions(&key32(&public_key)?, permissions.into())
            .map_err(trust_error)
    }

    /// Removes a device. Returns the signed record to send to every other
    /// device of the group.
    pub fn revoke(&self, public_key: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let record = lock(&self.trust)?
            .revoke(&key32(&public_key)?, &self.identity, now_secs())
            .map_err(trust_error)?;
        self.announce(oc::DeviceEvent::Revoked {
            device: oc::DeviceId::from_public_key(&record.subject()),
        });
        Ok(record.encode())
    }

    /// The Undo on an "added by" notice.
    pub fn undo_introduction(&self, public_key: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let record = lock(&self.trust)?
            .undo_introduction(&key32(&public_key)?, &self.identity, now_secs())
            .map_err(trust_error)?;
        self.announce(oc::DeviceEvent::Revoked {
            device: oc::DeviceId::from_public_key(&record.subject()),
        });
        Ok(record.encode())
    }

    pub fn forget_room_device(&self, public_key: Vec<u8>) -> Result<(), CoreError> {
        lock(&self.trust)?
            .forget_room_device(&key32(&public_key)?)
            .map_err(trust_error)
    }

    /// Forgets every room pairing; the app asks for the room admin PIN first.
    pub fn clear_room_devices(&self) -> Result<u64, CoreError> {
        let removed = lock(&self.trust)?
            .clear_room_devices()
            .map_err(trust_error)?;
        Ok(removed as u64)
    }

    // -- introductions --

    /// Signed introductions of this device's other devices for `peer_key`, plus
    /// the revocations it knows. Asks the person to unlock first.
    pub fn records_for(&self, peer_key: Vec<u8>) -> Result<Vec<Vec<u8>>, CoreError> {
        let records = lock(&self.trust)?
            .records_for(&key32(&peer_key)?, &self.identity, now_secs())
            .map_err(trust_error)?;
        Ok(records.iter().map(oc::SignedRecord::encode).collect())
    }

    /// Applies a record from a peer. Returns an event when something changed.
    pub fn apply_record(&self, record: Vec<u8>) -> Result<Option<DeviceEvent>, CoreError> {
        let record = oc::SignedRecord::decode(&record).map_err(trust_error)?;
        let event = lock(&self.trust)?
            .apply_record(&record, now_secs())
            .map_err(trust_error)?;
        Ok(event.map(|e| self.announce(e)))
    }

    // -- headless approvals --

    /// Headless host: a new device asks for access. Returns the request to show
    /// on the owner's other devices.
    pub fn request_approval(
        &self,
        requester_key: Vec<u8>,
        requester_name: String,
        requester_platform: Platform,
    ) -> Result<Vec<u8>, CoreError> {
        let request = lock(&self.trust)?
            .request_approval(
                key32(&requester_key)?,
                &requester_name,
                requester_platform.into(),
                now_secs(),
            )
            .map_err(trust_error)?;
        Ok(request.encode())
    }

    /// Approving device: answers a request about a host it trusts. Asks the
    /// person to unlock first.
    pub fn approve(
        &self,
        request: Vec<u8>,
        permissions: Permissions,
    ) -> Result<Vec<u8>, CoreError> {
        let request = oc::ApprovalRequest::decode(&request).map_err(trust_error)?;
        let approval = lock(&self.trust)?
            .approve(&request, permissions.into(), &self.identity, now_secs())
            .map_err(trust_error)?;
        Ok(approval.encode())
    }

    /// Headless host: accepts an approval signed by a device it trusts.
    pub fn apply_approval(&self, approval: Vec<u8>) -> Result<DeviceEvent, CoreError> {
        let approval = oc::Approval::decode(&approval).map_err(trust_error)?;
        let event = lock(&self.trust)?
            .apply_approval(&approval, now_secs())
            .map_err(trust_error)?;
        Ok(self.announce(event))
    }

    // -- long-code upgrade --

    /// This device's hello for the upgrade of a long-code pairing. The
    /// fingerprint is the pinned certificate's SHA-256; `binding` is the TLS
    /// exporter value for the upgrade label.
    pub fn create_upgrade_hello(
        &self,
        role: UpgradeRole,
        pinned_fingerprint: Vec<u8>,
        binding: Vec<u8>,
    ) -> Result<Vec<u8>, CoreError> {
        let channel = oc::UpgradeChannel {
            pinned_fingerprint: key32(&pinned_fingerprint)?,
            binding: key32(&binding)?,
        };
        let hello = oc::UpgradeHello::new(
            &self.identity,
            &self.info.name,
            self.info.platform.into(),
            role.into(),
            &channel,
        )
        .map_err(trust_error)?;
        Ok(hello.encode())
    }

    /// Verifies the peer's hello and stores it as a personal device. `sender`
    /// is the role the peer plays.
    pub fn complete_upgrade(
        &self,
        sender: UpgradeRole,
        pinned_fingerprint: Vec<u8>,
        binding: Vec<u8>,
        hello: Vec<u8>,
    ) -> Result<DeviceEvent, CoreError> {
        let channel = oc::UpgradeChannel {
            pinned_fingerprint: key32(&pinned_fingerprint)?,
            binding: key32(&binding)?,
        };
        let hello = oc::UpgradeHello::decode(&hello).map_err(trust_error)?;
        let (peer, platform) = hello.verify(sender.into(), &channel).map_err(trust_error)?;
        let event = lock(&self.trust)?
            .add_paired(&peer, platform, oc::DeviceKind::Personal, now_secs())
            .map_err(trust_error)?;
        Ok(self.announce(event))
    }
}

impl std::fmt::Debug for PairingHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingHandle").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core")
            .field("device", &self.info.name)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_convert_both_ways() {
        let all = Permissions {
            view: true,
            control: true,
            clipboard: true,
            files: true,
            cast: true,
            touch_back: true,
        };
        let core: oc::Permissions = all.into();
        assert_eq!(core.bits(), 63);
        assert_eq!(Permissions::from(core), all);
        let none: oc::Permissions = Permissions::default().into();
        assert!(none.is_empty());
    }

    #[test]
    fn keys_must_be_32_bytes() {
        assert!(key32(&[0u8; 32]).is_ok());
        assert!(matches!(
            key32(&[0u8; 31]),
            Err(CoreError::InvalidArgument(_))
        ));
    }
}
