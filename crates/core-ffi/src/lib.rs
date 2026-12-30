//! UniFFI bindings of `oyna-core` for the native apps (Swift and Kotlin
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

use oyna_core as oc;

uniffi::setup_scaffolding!();

#[cfg(unix)]
pub mod drop;
pub mod history;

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
    /// The TLS ClientHello has not fully arrived; read more and try again.
    #[error("the TLS ClientHello is incomplete")]
    Incomplete,
    #[error("session: {0}")]
    Session(String),
    #[error("internal error: {0}")]
    Internal(String),
}

fn session_error(error: oc::SessionError) -> CoreError {
    CoreError::Session(error.to_string())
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

/// Plan 02: writes the app's advertising key into a fresh helper identity.
///
/// The helper is created by the privileged installer with the file key store,
/// so the same store must be passed here. Idempotent for the same key; a
/// different key is refused rather than silently replacing the Mac's identity
/// on the network.
///
/// # Errors
///
/// [`CoreError::InvalidArgument`] for a key that is not 32 bytes,
/// [`CoreError::KeyStore`] when the file cannot be sealed or written.
#[uniffi::export]
pub fn import_advertising_key(
    key_store: Arc<dyn PlatformKeyStore>,
    data_dir: String,
    key: Vec<u8>,
) -> Result<(), CoreError> {
    let key = key32(&key)?;
    let adapter = KeyStoreAdapter(key_store);
    oc::AdvertisingKey::import(&adapter, std::path::Path::new(&data_dir), key)
        .map(|_| ())
        .map_err(|error| CoreError::KeyStore(error.to_string()))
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

/// Which trust relationship a pairing creates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DeviceKind {
    Personal,
    Saved,
}

impl From<oc::DeviceKind> for DeviceKind {
    fn from(k: oc::DeviceKind) -> Self {
        match k {
            oc::DeviceKind::Personal => Self::Personal,
            oc::DeviceKind::Saved => Self::Saved,
        }
    }
}

/// Which trust tier the person chose when confirming a pairing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum PairingChoice {
    Once,
    Save,
    Mine,
}

impl From<PairingChoice> for oc::PairingTier {
    fn from(c: PairingChoice) -> Self {
        match c {
            PairingChoice::Once => Self::Once,
            PairingChoice::Save => Self::Saved,
            PairingChoice::Mine => Self::Mine,
        }
    }
}

impl From<oc::PairingTier> for PairingChoice {
    fn from(t: oc::PairingTier) -> Self {
        match t {
            oc::PairingTier::Once => Self::Once,
            oc::PairingTier::Saved => Self::Save,
            oc::PairingTier::Mine => Self::Mine,
        }
    }
}

/// A one-off access request, named for the person who answers it.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ApprovalRequestInfo {
    /// The device asking, as it names itself, cleaned to one short line.
    pub requester_name: String,
    pub requester_platform: Platform,
    /// This person's own device the request is for.
    pub host_name: String,
}

/// What a peer may do to or with this device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, uniffi::Record)]
pub struct Permissions {
    pub view: bool,
    pub control: bool,
    pub clipboard: bool,
    pub files: bool,
}

impl From<Permissions> for oc::Permissions {
    fn from(p: Permissions) -> Self {
        [
            (p.view, oc::Permissions::VIEW),
            (p.control, oc::Permissions::CONTROL),
            (p.clipboard, oc::Permissions::CLIPBOARD),
            (p.files, oc::Permissions::FILES),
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
        }
    }
}

/// Today's anonymous advertisement for this device (plan 14 section A).
///
/// `rid` is the eight public bytes a scan carries; `label` is the full neutral
/// service name ("Mac · 7F2K"). Both rotate at midnight UTC. Never log the key.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AdvertisingCode {
    pub rid: Vec<u8>,
    pub label: String,
}

/// This device.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct DeviceInfo {
    pub public_key: Vec<u8>,
    pub device_id: Vec<u8>,
    pub name: String,
    pub platform: Platform,
}

/// One network interface a trusted host can be woken on, from the `wake`
/// object in its capabilities.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WakeInterface {
    /// Hardware address, `"3c:22:fb:12:34:56"`.
    pub mac: String,
    /// IPv4 subnet broadcast address, `"192.168.1.255"`.
    pub broadcast: String,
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
    /// For Saved devices, whether to raise the Allow prompt on each connect.
    pub ask_each_time: bool,
    /// Unix seconds when this device was last seen (0 = never).
    pub last_seen: u64,
    /// Optional local-only nickname overriding `name` in the UI.
    pub nickname: Option<String>,
    /// `true` when the device reported how to wake it, so `wake_device` can
    /// send it a magic packet while it sleeps.
    pub can_wake: bool,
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
            ask_each_time: d.ask_each_time,
            last_seen: d.last_seen,
            nickname: d.nickname.clone(),
            can_wake: d
                .wake
                .as_ref()
                .is_some_and(|wake| !oc::wake::WakeTarget::from_details(wake).is_empty()),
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
    pub platform: Platform,
}

impl From<oc::PairedPeer> for PairedPeer {
    fn from(p: oc::PairedPeer) -> Self {
        Self {
            public_key: p.public_key.to_vec(),
            device_id: p.device_id.as_bytes().to_vec(),
            name: p.name,
            platform: p.platform.into(),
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
    /// This device was connected to (the host side): a one-time pairing then
    /// only has [`oc::ONCE_START_WINDOW`] to open its session.
    responder: bool,
}

/// A started exchange and the first message to send.
#[derive(Debug, uniffi::Record)]
pub struct PairingStart {
    pub session: Arc<PairingHandle>,
    pub message: Vec<u8>,
}

impl PairingHandle {
    fn note_rejection(&self) {
        if let Ok(mut gate) = self.gate.lock()
            && let Some(gate) = gate.as_mut()
        {
            gate.record_rejection(Instant::now());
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

    /// The person accepted on the compare screen with `choice`.
    pub fn accept(&self, choice: PairingChoice) -> Result<Vec<u8>, CoreError> {
        let result = lock(&self.session)?.accept(&self.identity, choice.into());
        Ok(self.pairing(result)?.encode())
    }

    /// The resolved pairing tier once both people have confirmed: `min(local, peer)`.
    pub fn tier(&self) -> Result<PairingChoice, CoreError> {
        lock(&self.session)?
            .tier()
            .map(PairingChoice::from)
            .ok_or_else(|| CoreError::Pairing("the pairing is not complete".into()))
    }

    /// This side's chosen pairing tier, if already selected.
    pub fn local_tier(&self) -> Result<Option<PairingChoice>, CoreError> {
        Ok(lock(&self.session)?.local_tier().map(PairingChoice::from))
    }

    /// The peer's signed pairing tier, once its `Confirm` has verified.
    pub fn peer_tier(&self) -> Result<Option<PairingChoice>, CoreError> {
        Ok(lock(&self.session)?.peer_tier().map(PairingChoice::from))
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

    /// The peer's advertised device name, if known from the pairing messages.
    pub fn peer_name(&self) -> Result<Option<String>, CoreError> {
        Ok(lock(&self.session)?.peer_name().map(str::to_owned))
    }

    /// The scan proof message to send, if this is a scanner session that computed it.
    pub fn scan_proof_message(&self) -> Result<Option<Vec<u8>>, CoreError> {
        Ok(lock(&self.session)?
            .scan_proof_message()
            .map(|m| m.encode()))
    }

    /// Verifies the received scan proof on the host with the offer secret.
    pub fn verify_scan_proof(&self, secret: Vec<u8>) -> Result<(), CoreError> {
        let sec: [u8; oc::SECRET_LEN] = secret
            .try_into()
            .map_err(|_| CoreError::InvalidArgument("scan secret must be 32 bytes".into()))?;
        let result = lock(&self.session)?.verify_scan_proof(&sec);
        self.pairing(result)
    }

    /// The offer id if in scan mode.
    pub fn offer_id(&self) -> Result<Option<Vec<u8>>, CoreError> {
        Ok(lock(&self.session)?.offer_id().map(|id| id.to_vec()))
    }

    /// Whether this pairing session is in scan mode.
    pub fn is_scan_mode(&self) -> Result<bool, CoreError> {
        Ok(lock(&self.session)?.is_scan_mode())
    }
}

/// The parsed contents of a scan-to-pair QR code.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScanPayloadInfo {
    pub version: u8,
    pub offer_id: Vec<u8>,
    pub key_tag: Vec<u8>,
    pub addresses: Vec<String>,
    pub raw_url: String,
}

/// A rendered QR matrix of booleans for native UI rendering.
#[derive(Debug, Clone, uniffi::Record)]
pub struct QrMatrixInfo {
    pub width: u32,
    pub modules: Vec<bool>,
}

/// Manages an active scan offer on a device waiting to be paired.
#[derive(uniffi::Object)]
pub struct ScanOfferHandle {
    manager: Mutex<oc::ScanOfferManager>,
}

impl std::fmt::Debug for ScanOfferHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanOfferHandle").finish_non_exhaustive()
    }
}

#[uniffi::export]
impl ScanOfferHandle {
    pub fn current_qr_text(&self) -> Result<String, CoreError> {
        Ok(lock(&self.manager)?.current_qr_text())
    }

    pub fn current_qr_matrix(&self) -> Result<QrMatrixInfo, CoreError> {
        let text = lock(&self.manager)?.current_qr_text();
        let matrix =
            oc::QrMatrix::generate(&text).map_err(|e| CoreError::Internal(e.to_string()))?;
        Ok(QrMatrixInfo {
            width: matrix.width,
            modules: matrix.modules,
        })
    }

    pub fn rotate_if_due(&self) -> Result<bool, CoreError> {
        lock(&self.manager)?
            .rotate_if_due(Instant::now())
            .map_err(|e| CoreError::Offer(e.to_string()))
    }

    pub fn current_offer_id(&self) -> Result<Vec<u8>, CoreError> {
        Ok(lock(&self.manager)?.current_payload().offer_id.to_vec())
    }

    pub fn current_secret(&self) -> Result<Vec<u8>, CoreError> {
        Ok(lock(&self.manager)?.current_payload().secret.0.to_vec())
    }
}

/// Parses a scan payload URL.
#[uniffi::export]
pub fn parse_scan_payload(url: String) -> Result<ScanPayloadInfo, CoreError> {
    let payload =
        oc::ScanPayload::parse(&url).map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    Ok(ScanPayloadInfo {
        version: payload.version,
        offer_id: payload.offer_id.to_vec(),
        key_tag: payload.key_tag.to_vec(),
        addresses: payload.addresses,
        raw_url: url,
    })
}

/// Generates a QR matrix from arbitrary text.
#[uniffi::export]
pub fn generate_qr_matrix(text: String) -> Result<QrMatrixInfo, CoreError> {
    let matrix =
        oc::QrMatrix::generate(&text).map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
    Ok(QrMatrixInfo {
        width: matrix.width,
        modules: matrix.modules,
    })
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
    trust: Arc<Mutex<oc::TrustStore>>,
    offer: SharedGate,
    info: Mutex<DeviceInfo>,
    listener: Mutex<Option<Arc<dyn DeviceEventListener>>>,
    sessions: oc::TrustedSessionConfigs,
    #[cfg(unix)]
    meetings: Arc<oyna_drop::Meetings>,
    data_dir: String,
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

    fn start(
        &self,
        session: oc::PairingSession,
        message: &oc::Message,
        responder: bool,
    ) -> PairingStart {
        PairingStart {
            session: Arc::new(PairingHandle {
                identity: Arc::clone(&self.identity),
                session: Mutex::new(session),
                gate: Arc::clone(&self.offer),
                responder,
            }),
            message: message.encode(),
        }
    }
}

#[uniffi::export]
impl Core {
    /// Opens (or creates) this device's identity and trust store in `data_dir`.
    /// Key material is sealed through `key_store`; nothing secret is written in
    /// the clear. Uses any previously chosen device name from `data_dir`,
    /// otherwise `device_name` as the fallback guess.
    #[uniffi::constructor]
    pub fn new(
        key_store: Arc<dyn PlatformKeyStore>,
        data_dir: String,
        device_name: String,
        platform: Platform,
    ) -> Result<Arc<Self>, CoreError> {
        let adapter: Arc<dyn oc::KeyStore> = Arc::new(KeyStoreAdapter(key_store));
        let dir = std::path::Path::new(&data_dir);
        let identity = oc::Identity::load_or_create(&*adapter, dir)
            .map_err(|e| CoreError::KeyStore(e.to_string()))?;
        let trust = oc::TrustStore::load_or_create(&identity, adapter, dir).map_err(trust_error)?;
        let resolved_name = oc::load_device_name(dir).unwrap_or(device_name);
        let info = DeviceInfo {
            public_key: identity.public_key().to_vec(),
            device_id: identity.device_id().as_bytes().to_vec(),
            name: resolved_name,
            platform,
        };
        let identity = Arc::new(identity);
        let trust = Arc::new(Mutex::new(trust));
        let sessions = oc::TrustedSessionConfigs::new(
            Arc::clone(&identity),
            trust.clone(),
            &oc::Resumption::new(),
        )
        .map_err(session_error)?;
        Ok(Arc::new(Self {
            identity,
            trust,
            offer: Arc::new(Mutex::new(None)),
            info: Mutex::new(info),
            listener: Mutex::new(None),
            sessions,
            #[cfg(unix)]
            meetings: Arc::default(),
            data_dir,
        }))
    }

    pub fn this_device(&self) -> DeviceInfo {
        self.info
            .lock()
            .map_or_else(|e| e.into_inner().clone(), |i| i.clone())
    }

    pub fn device_name(&self) -> String {
        self.this_device().name
    }

    pub fn set_device_name(&self, name: String) -> Result<(), CoreError> {
        oc::save_device_name(std::path::Path::new(&self.data_dir), &name)
            .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
        lock(&self.info)?.name = name;
        Ok(())
    }

    #[must_use]
    pub fn has_chosen_name(&self) -> bool {
        oc::has_chosen_name(std::path::Path::new(&self.data_dir))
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

    /// This device's Ed25519 public key (32 bytes).
    ///
    /// The privileged installer (plan 02) prints it after creating the
    /// login-window helper's identity, and the user-session app stores it as a
    /// paired sibling; nothing else needs it.
    #[must_use]
    pub fn public_key(&self) -> Vec<u8> {
        self.identity.public_key().to_vec()
    }

    /// The 32-byte advertising key (plan 14 A).
    ///
    /// Secret: a host sends it only over an authenticated session (type 29),
    /// and the privileged installer copies it to the login-window helper. It
    /// must never reach a log, a TXT record or another app's UI.
    #[must_use]
    pub fn advertising_key(&self) -> Vec<u8> {
        self.identity.advertising_key().as_bytes().to_vec()
    }

    /// Today's rid and neutral label, e.g. `"Mac \u{b7} 7F2K"`.
    ///
    /// `platform_word` is the local word for this machine ("Mac", "Windows");
    /// it is not personal and is the same every day.
    pub fn advertising_code(&self, platform_word: String) -> Result<AdvertisingCode, CoreError> {
        let key = self.identity.advertising_key();
        let today = key.today(SystemTime::now());
        Ok(AdvertisingCode {
            rid: today.bytes.to_vec(),
            label: oc::neutral_label(&platform_word, &today.bytes),
        })
    }

    /// Stores the advertising key a trusted host sent on a session (type 29).
    ///
    /// Returns `false` when the host is not in this device's trust store, so a
    /// one-off or unauthenticated host leaves nothing behind.
    pub fn store_advertising_key(
        &self,
        public_key: Vec<u8>,
        key: Vec<u8>,
    ) -> Result<bool, CoreError> {
        let key: [u8; oc::ADVERTISING_KEY_LEN] = key
            .try_into()
            .map_err(|_| CoreError::InvalidArgument("an advertising key is 32 bytes".into()))?;
        self.lock_trust()?
            .set_advertising_key(&key32(&public_key)?, key)
            .map_err(trust_error)
    }

    /// Stores a trusted host's wake details from the `wake` object in its
    /// capabilities (plan 17), so it can be woken later while it sleeps.
    ///
    /// Returns `false` when the host is not in this device's trust store, so a
    /// one-off or unauthenticated host leaves nothing behind. At most 16
    /// interfaces are kept.
    pub fn store_wake(
        &self,
        public_key: Vec<u8>,
        interfaces: Vec<WakeInterface>,
    ) -> Result<bool, CoreError> {
        let details = oc::WakeDetails {
            interfaces: interfaces
                .into_iter()
                .take(16)
                .map(|interface| oc::WakeInterface {
                    mac: interface.mac,
                    broadcast: interface.broadcast,
                })
                .collect(),
        };
        self.lock_trust()?
            .set_wake(&key32(&public_key)?, details)
            .map_err(trust_error)
    }

    /// The trusted device behind a scanned rid, checking today's and
    /// yesterday's value. `None` means the scan is not one of this device's.
    pub fn resolve_advertising_rid(
        &self,
        rid: Vec<u8>,
    ) -> Result<Option<TrustedDevice>, CoreError> {
        let rid: [u8; oc::RID_LEN] = rid
            .try_into()
            .map_err(|_| CoreError::InvalidArgument("a rid is 8 bytes".into()))?;
        Ok(self
            .lock_trust()?
            .device_for_rid(&rid, SystemTime::now())
            .map(TrustedDevice::from))
    }

    pub fn trusted_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(self
            .lock_trust()?
            .devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    pub fn my_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(self
            .lock_trust()?
            .my_devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    pub fn saved_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(self
            .lock_trust()?
            .saved_devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    pub fn stale_my_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(self
            .lock_trust()?
            .stale_my_devices(now_secs(), oc::MY_DEVICES_REVIEW_AFTER.as_secs())
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    #[must_use]
    pub fn my_devices_soft_cap(&self) -> u32 {
        u32::try_from(oc::MY_DEVICES_SOFT_CAP).unwrap_or(8)
    }

    /// Whether `public_key` is trusted and holds every permission set in
    /// `permissions`.
    pub fn allows(&self, public_key: Vec<u8>, permissions: Permissions) -> Result<bool, CoreError> {
        Ok(self
            .lock_trust()?
            .allows(&key32(&public_key)?, permissions.into()))
    }

    pub fn is_revoked(&self, public_key: Vec<u8>) -> Result<bool, CoreError> {
        Ok(self.lock_trust()?.is_revoked(&key32(&public_key)?))
    }

    /// The devices trusted "Just this once" right now. They are never in
    /// [`Core::trusted_devices`].
    pub fn once_devices(&self) -> Result<Vec<TrustedDevice>, CoreError> {
        Ok(self
            .lock_trust()?
            .once_devices()
            .iter()
            .map(TrustedDevice::from)
            .collect())
    }

    /// Whether `public_key` is trusted only "Just this once" right now.
    pub fn is_once(&self, public_key: Vec<u8>) -> Result<bool, CoreError> {
        Ok(self.lock_trust()?.is_once(&key32(&public_key)?))
    }

    /// A host's session with a one-time device started. Returns the seconds it
    /// may run, or `None` when the one-time trust has already ended.
    pub fn begin_once(&self, public_key: Vec<u8>) -> Result<Option<u64>, CoreError> {
        Ok(self
            .lock_trust()?
            .begin_once(&key32(&public_key)?)
            .map(|left| left.as_secs()))
    }

    /// A host's session with a one-time device ended; it may reconnect for
    /// 30 seconds and is then forgotten.
    pub fn end_once(&self, public_key: Vec<u8>) -> Result<(), CoreError> {
        self.lock_trust()?.end_once(&key32(&public_key)?);
        Ok(())
    }

    /// Forgets a one-time device now. Returns whether there was one.
    pub fn forget_once(&self, public_key: Vec<u8>) -> Result<bool, CoreError> {
        Ok(self.lock_trust()?.forget_once(&key32(&public_key)?))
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
        let info = self.this_device();
        let (session, message) = oc::PairingSession::initiate_with_platform(
            &self.identity,
            &info.name,
            info.platform.into(),
            key32(&channel_binding)?,
        )
        .map_err(|e| CoreError::Pairing(e.to_string()))?;
        Ok(self.start(session, &message, false))
    }

    /// Starts a pairing as the device that was connected to, from the peer's
    /// first message. Automatically opens an offer gate if none is open or the
    /// previous one expired or was used, while still enforcing lockouts.
    pub fn begin_pairing_responder(
        &self,
        channel_binding: Vec<u8>,
        commit: Vec<u8>,
    ) -> Result<PairingStart, CoreError> {
        let now = Instant::now();
        {
            let mut offer = lock(&self.offer)?;
            match offer.as_ref().map(|gate| gate.check(now)) {
                None | Some(Err(oc::GateError::Expired | oc::GateError::Used)) => {
                    *offer = Some(oc::OfferGate::new(now));
                }
                Some(Err(err @ oc::GateError::LockedOut { .. })) => {
                    return Err(CoreError::Offer(err.to_string()));
                }
                Some(Ok(())) => {}
            }
        }
        let commit = oc::Message::decode(&commit).map_err(|e| CoreError::Pairing(e.to_string()))?;
        let info = self.this_device();
        let (session, message) = oc::PairingSession::respond_with_platform(
            &self.identity,
            &info.name,
            info.platform.into(),
            key32(&channel_binding)?,
            commit,
        )
        .map_err(|e| {
            if let Ok(mut gate) = self.offer.lock()
                && let Some(gate) = gate.as_mut()
            {
                gate.record_rejection(Instant::now());
            }
            CoreError::Pairing(e.to_string())
        })?;
        Ok(self.start(session, &message, true))
    }

    /// Creates a scan offer for this host with its LAN addresses.
    pub fn create_scan_offer(
        &self,
        addresses: Vec<String>,
        base_url: Option<String>,
    ) -> Result<Arc<ScanOfferHandle>, CoreError> {
        let mut host_pk = [0u8; oc::PUBLIC_KEY_LEN];
        host_pk.copy_from_slice(self.identity.public_key());
        let manager = oc::ScanOfferManager::new(Instant::now(), host_pk, addresses, base_url)
            .map_err(|e| CoreError::Pairing(e.to_string()))?;
        Ok(Arc::new(ScanOfferHandle {
            manager: Mutex::new(manager),
        }))
    }

    /// Starts a pairing exchange on the scanning phone from `payload_url`.
    pub fn begin_pairing_scan_initiator(
        &self,
        channel_binding: Vec<u8>,
        payload_url: String,
    ) -> Result<PairingStart, CoreError> {
        let payload = oc::ScanPayload::parse(&payload_url)
            .map_err(|e| CoreError::InvalidArgument(e.to_string()))?;
        let info = self.this_device();
        let (session, message) = oc::PairingSession::initiate_scan_with_platform(
            &self.identity,
            &info.name,
            info.platform.into(),
            key32(&channel_binding)?,
            payload,
        )
        .map_err(|e| CoreError::Pairing(e.to_string()))?;
        Ok(self.start(session, &message, false))
    }

    /// Stores the device a finished pairing produced using the resolved tier
    /// (`Once`, `Saved`, or `Mine`). Asks the person to unlock first for
    /// `Saved` and `Mine`. `peer_platform` comes from the app's own knowledge
    /// of the peer.
    ///
    /// A "Just this once" pairing ([`PairingHandle::tier`] == `Once`) is kept
    /// in memory only, without an unlock: a host side has two minutes to see
    /// the session start and should call [`Core::begin_once`] and
    /// [`Core::end_once`] around it; a viewer side trusts the host for at most
    /// an hour.
    pub fn finish_pairing(
        &self,
        session: Arc<PairingHandle>,
        peer_platform: Platform,
    ) -> Result<DeviceEvent, CoreError> {
        let (peer, tier) = {
            let guard = lock(&session.session)?;
            let peer = guard
                .paired_peer()
                .ok_or_else(|| CoreError::Pairing("the pairing is not complete".into()))?;
            let tier = guard
                .tier()
                .ok_or_else(|| CoreError::Pairing("the pairing tier is not resolved".into()))?;
            (peer, tier)
        };
        let resolved_platform = if peer.platform == oc::Platform::Unknown {
            peer_platform.into()
        } else {
            peer.platform
        };
        let event = match tier {
            oc::PairingTier::Once => {
                let window = if session.responder {
                    oc::ONCE_START_WINDOW
                } else {
                    oc::ONCE_LIFETIME
                };
                self.lock_trust()?
                    .add_once(&peer, resolved_platform, now_secs(), window)
                    .map_err(trust_error)?
            }
            oc::PairingTier::Saved => {
                let keystore = self.lock_trust()?.keystore();
                keystore
                    .authenticate("Save this device")
                    .map_err(|error| trust_error(oc::TrustError::from(error)))?;
                self.lock_trust()?
                    .add_paired_without_prompt(
                        &peer,
                        resolved_platform,
                        oc::DeviceKind::Saved,
                        now_secs(),
                    )
                    .map_err(trust_error)?
            }
            oc::PairingTier::Mine => {
                let keystore = self.lock_trust()?.keystore();
                keystore
                    .authenticate("Add to My Devices")
                    .map_err(|error| trust_error(oc::TrustError::from(error)))?;
                self.lock_trust()?
                    .add_paired_without_prompt(
                        &peer,
                        resolved_platform,
                        oc::DeviceKind::Personal,
                        now_secs(),
                    )
                    .map_err(trust_error)?
            }
        };
        if let Some(gate) = lock(&self.offer)?.as_mut() {
            gate.consume();
        }
        Ok(self.announce(event))
    }

    // -- permissions, device tier management, and removal --

    pub fn set_permissions(
        &self,
        public_key: Vec<u8>,
        permissions: Permissions,
    ) -> Result<(), CoreError> {
        self.lock_trust()?
            .set_permissions(&key32(&public_key)?, permissions.into())
            .map_err(trust_error)
    }

    pub fn promote_to_mine(&self, public_key: Vec<u8>) -> Result<DeviceEvent, CoreError> {
        let key = key32(&public_key)?;
        let keystore = self.lock_trust()?.keystore();
        keystore
            .authenticate("Add to My Devices")
            .map_err(|error| trust_error(oc::TrustError::from(error)))?;
        let event = self
            .lock_trust()?
            .promote_to_mine_without_prompt(&key)
            .map_err(trust_error)?;
        Ok(self.announce(event))
    }

    /// Sends a sleeping trusted device its magic packet and returns how many
    /// datagrams went out. Blocks about 200 ms: call it off the main thread,
    /// then connect as usual and allow the device up to 30 s to answer.
    pub fn wake_device(&self, public_key: Vec<u8>) -> Result<u32, CoreError> {
        let key = key32(&public_key)?;
        let details = self.lock_trust()?.wake_for(&key).cloned().ok_or_else(|| {
            CoreError::InvalidArgument("this device has not said how to wake it".to_owned())
        })?;
        let sent = oc::wake::send_now(&details).map_err(|error| {
            CoreError::Internal(format!("could not send the wake packet: {error}"))
        })?;
        Ok(u32::try_from(sent).unwrap_or(u32::MAX))
    }

    pub fn remove_saved_device(&self, public_key: Vec<u8>) -> Result<(), CoreError> {
        self.lock_trust()?
            .remove_saved_device(&key32(&public_key)?)
            .map_err(trust_error)
    }

    pub fn set_ask_each_time(&self, public_key: Vec<u8>, ask: bool) -> Result<(), CoreError> {
        self.lock_trust()?
            .set_ask_each_time(&key32(&public_key)?, ask)
            .map_err(trust_error)
    }

    pub fn set_device_nickname(
        &self,
        public_key: Vec<u8>,
        nickname: Option<String>,
    ) -> Result<(), CoreError> {
        self.lock_trust()?
            .set_nickname(&key32(&public_key)?, nickname)
            .map_err(trust_error)
    }

    /// Removes a device. Returns the signed record to send to every other
    /// device of the group.
    pub fn revoke(&self, public_key: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let record = self
            .lock_trust()?
            .revoke(&key32(&public_key)?, &self.identity, now_secs())
            .map_err(trust_error)?;
        self.announce(oc::DeviceEvent::Revoked {
            device: oc::DeviceId::from_public_key(&record.subject()),
        });
        Ok(record.encode())
    }

    /// The Undo on an "added by" notice.
    pub fn undo_introduction(&self, public_key: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        let record = self
            .lock_trust()?
            .undo_introduction(&key32(&public_key)?, &self.identity, now_secs())
            .map_err(trust_error)?;
        self.announce(oc::DeviceEvent::Revoked {
            device: oc::DeviceId::from_public_key(&record.subject()),
        });
        Ok(record.encode())
    }

    // -- introductions --

    /// Signed introductions of this device's other devices for `peer_key`, plus
    /// the revocations it knows. Asks the person to unlock first.
    pub fn records_for(&self, peer_key: Vec<u8>) -> Result<Vec<Vec<u8>>, CoreError> {
        let key = key32(&peer_key)?;
        // Unlock before taking the trust lock. The platform callback can block
        // on a person (Touch ID or a Keychain prompt), while a TLS handshake on
        // another thread needs the same lock to check the peer's certificate.
        // Holding it across the callback deadlocked the host after the first
        // session: every later viewer hung in the handshake (rig, 2026-11-01).
        let (pending, keystore) = {
            let store = self.lock_trust()?;
            (
                store.has_pending_introductions(&key).map_err(trust_error)?,
                store.keystore(),
            )
        };
        if !pending {
            return Ok(Vec::new());
        }
        if let Err(error) = keystore.authenticate("Introduce your devices") {
            if let Ok(mut store) = self.trust.lock() {
                store.mark_introductions_declined(&key);
            }
            return Err(CoreError::KeyStore(error.to_string()));
        }
        let records = self
            .lock_trust()?
            .records_for_without_prompt(&key, &self.identity, now_secs())
            .map_err(trust_error)?;
        Ok(records.iter().map(oc::SignedRecord::encode).collect())
    }

    /// Applies a record from a peer. Returns an event when something changed.
    pub fn apply_record(&self, record: Vec<u8>) -> Result<Option<DeviceEvent>, CoreError> {
        let record = oc::SignedRecord::decode(&record).map_err(trust_error)?;
        let event = self
            .lock_trust()?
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
        let request = self
            .lock_trust()?
            .request_approval(
                key32(&requester_key)?,
                &requester_name,
                requester_platform.into(),
                now_secs(),
            )
            .map_err(trust_error)?;
        Ok(request.encode())
    }

    /// Approving device: who asks to use which of this person's devices.
    /// Show both names and ask before calling [`approve`](Self::approve);
    /// fails the same way `approve` would (unknown host, expired request).
    pub fn describe_approval_request(
        &self,
        request: Vec<u8>,
    ) -> Result<ApprovalRequestInfo, CoreError> {
        let request = oc::ApprovalRequest::decode(&request).map_err(trust_error)?;
        let summary = lock(&self.trust)?
            .describe_approval(&request, now_secs())
            .map_err(trust_error)?;
        Ok(ApprovalRequestInfo {
            requester_name: summary.requester_name,
            requester_platform: summary.requester_platform.into(),
            host_name: summary.host_name,
        })
    }

    /// Approving device: answers a request about a host it trusts. Asks the
    /// person to unlock first.
    pub fn approve(
        &self,
        request: Vec<u8>,
        permissions: Permissions,
    ) -> Result<Vec<u8>, CoreError> {
        let request = oc::ApprovalRequest::decode(&request).map_err(trust_error)?;
        let approval = self
            .lock_trust()?
            .approve(&request, permissions.into(), &self.identity, now_secs())
            .map_err(trust_error)?;
        Ok(approval.encode())
    }

    /// Stores a one-off visitor because the host person chose to remember it.
    pub fn remember_one_off(
        &self,
        peer_key: Vec<u8>,
        name: String,
        platform: Platform,
    ) -> Result<DeviceEvent, CoreError> {
        let key = key32(&peer_key)?;
        let keystore = self.lock_trust()?.keystore();
        keystore
            .authenticate("Save this device")
            .map_err(|error| trust_error(oc::TrustError::from(error)))?;
        let peer = oc::PairedPeer {
            public_key: key,
            device_id: oc::DeviceId::from_public_key(&key),
            name,
            platform: platform.into(),
        };
        let event = self
            .lock_trust()?
            .add_paired_without_prompt(&peer, platform.into(), oc::DeviceKind::Saved, now_secs())
            .map_err(trust_error)?;
        Ok(self.announce(event))
    }

    /// Trusts a device this machine paired locally, without a network
    /// handshake (plan 02: the app and its login-window helper).
    ///
    /// Asks for the platform unlock like any pairing; a revoked key stays
    /// revoked.
    pub fn add_local_sibling(
        &self,
        peer_key: Vec<u8>,
        name: String,
        platform: Platform,
    ) -> Result<DeviceEvent, CoreError> {
        let key = key32(&peer_key)?;
        self.lock_trust()?
            .authenticate("Trust a device on this Mac")
            .map_err(trust_error)?;
        let mut trust = self.lock_trust()?;
        if trust.is_revoked(&key) {
            return Err(CoreError::Trust("the device was revoked".into()));
        }
        let peer = oc::PairedPeer {
            public_key: key,
            device_id: oc::DeviceId::from_public_key(&key),
            name,
            platform: platform.into(),
        };
        let event = trust
            .add_paired_without_prompt(&peer, platform.into(), oc::DeviceKind::Personal, now_secs())
            .map_err(trust_error)?;
        drop(trust);
        Ok(self.announce(event))
    }

    /// Headless host: accepts an approval signed by a device it trusts.
    pub fn apply_approval(&self, approval: Vec<u8>) -> Result<DeviceEvent, CoreError> {
        let approval = oc::Approval::decode(&approval).map_err(trust_error)?;
        let event = self
            .lock_trust()?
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
        let info = self.this_device();
        let hello = oc::UpgradeHello::new(
            &self.identity,
            &info.name,
            info.platform.into(),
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
        self.lock_trust()?
            .authenticate("Add a device")
            .map_err(trust_error)?;
        let event = self
            .lock_trust()?
            .add_paired_without_prompt(&peer, platform, oc::DeviceKind::Personal, now_secs())
            .map_err(trust_error)?;
        Ok(self.announce(event))
    }

    // -- TLS sessions (the app owns the socket) --

    /// Starts the viewer side of a TLS session.
    ///
    /// With `pairing` true it uses the pairing server name and accepts any
    /// well-formed device key, because the pairing exchange over the same
    /// connection decides whether to trust it. Otherwise only trusted devices
    /// are accepted. The first [`TlsSession::take_outgoing`] is the ClientHello.
    pub fn start_client_session(&self, pairing: bool) -> Result<Arc<TlsSession>, CoreError> {
        let session = if pairing {
            oc::StreamSession::client(&self.identity, oc::PeerVerification::AnyKeyForPairing, true)
        } else {
            oc::StreamSession::trusted_client(&self.sessions)
        }
        .map_err(session_error)?;
        Ok(Arc::new(TlsSession {
            inner: Mutex::new(session),
        }))
    }

    /// The pinned certificate fingerprint of an old long pairing code.
    pub fn legacy_fingerprint(&self, code: String) -> Result<Vec<u8>, CoreError> {
        let key = oyna_pairing::PairingKey::parse(&code)
            .map_err(|error| CoreError::Pairing(error.to_string()))?;
        Ok(key.fingerprint().to_vec())
    }

    /// Starts the viewer side of an old pinned-code connection in the core, so
    /// Android and Apple can compute the `OPA2` channel binding. The app checks
    /// the token with `OPA2` and then runs the upgrade over this session.
    pub fn start_legacy_session(&self, code: String) -> Result<Arc<TlsSession>, CoreError> {
        let key = oyna_pairing::PairingKey::parse(&code)
            .map_err(|error| CoreError::Pairing(error.to_string()))?;
        let config = oc::legacy_client_config(*key.fingerprint()).map_err(session_error)?;
        let session = oc::StreamSession::legacy_client(config).map_err(session_error)?;
        Ok(Arc::new(TlsSession {
            inner: Mutex::new(session),
        }))
    }

    /// Pinned viewer that can act on an explicit OPA1-only ALPN selection.
    /// Other viewers continue to use start_legacy_session without ALPN.
    pub fn start_pinned_session(&self, code: String) -> Result<Arc<TlsSession>, CoreError> {
        let key = oyna_pairing::PairingKey::parse(&code)
            .map_err(|error| CoreError::Pairing(error.to_string()))?;
        let session = oyna_pairing::start_pinned_client(&key).map_err(session_error)?;
        Ok(Arc::new(TlsSession {
            inner: Mutex::new(session),
        }))
    }

    /// Starts a one-off session with a host outside the trust store. The
    /// caller must warn the person and must not store the host.
    pub fn start_one_off_session(&self) -> Result<Arc<TlsSession>, CoreError> {
        let session =
            oc::StreamSession::client_once(&self.identity, oc::PeerVerification::AnyKeyForPairing)
                .map_err(session_error)?;
        Ok(Arc::new(TlsSession {
            inner: Mutex::new(session),
        }))
    }

    /// Starts the host side from the first ClientHello bytes. Returns
    /// [`CoreError::Incomplete`] when a TCP read split the ClientHello; read
    /// more and call again with all the bytes received so far.
    pub fn start_server_session(
        &self,
        client_hello: Vec<u8>,
    ) -> Result<Arc<TlsSession>, CoreError> {
        match oc::StreamSession::server_cached(&self.sessions, &client_hello)
            .map_err(session_error)?
        {
            Some(session) => Ok(Arc::new(TlsSession {
                inner: Mutex::new(session),
            })),
            None => Err(CoreError::Incomplete),
        }
    }
}

/// Per-session keys from the TLS exporter: media encryption and its nonce.
#[derive(Clone, Debug, uniffi::Record)]
pub struct SessionSecrets {
    pub media_secret: Vec<u8>,
    pub nonce: Vec<u8>,
}

/// A TLS 1.3 connection driven by explicit byte buffers.
///
/// The app reads from and writes to its own socket:
/// 1. send [`TlsSession::take_outgoing`] (the ClientHello for a viewer, empty
///    for a host);
/// 2. feed received bytes to [`TlsSession::receive`] and write what it returns;
/// 3. repeat until [`TlsSession::is_handshaking`] is false;
/// 4. use [`TlsSession::send`] and [`TlsSession::read`] for application data.
#[derive(uniffi::Object)]
pub struct TlsSession {
    inner: Mutex<oc::StreamSession>,
}

#[uniffi::export]
impl TlsSession {
    /// Bytes waiting for the socket, including handshake records.
    pub fn take_outgoing(&self) -> Result<Vec<u8>, CoreError> {
        lock(&self.inner)?.take_outgoing().map_err(session_error)
    }

    /// Feeds bytes read from the socket and returns the bytes to write back.
    pub fn receive(&self, bytes: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        lock(&self.inner)?.receive(&bytes).map_err(session_error)
    }

    /// Encrypts application data and returns the records to write.
    pub fn send(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, CoreError> {
        lock(&self.inner)?.send(&plaintext).map_err(session_error)
    }

    /// Takes up to `max_bytes` of decrypted application data.
    #[must_use]
    pub fn read(&self, max_bytes: u32) -> Vec<u8> {
        match self.inner.lock() {
            Ok(mut session) => session.read(max_bytes as usize),
            Err(_) => Vec::new(),
        }
    }

    #[must_use]
    pub fn is_handshaking(&self) -> bool {
        self.inner
            .lock()
            .is_ok_and(|session| session.is_handshaking())
    }

    /// The verified host explicitly selected OPA1. Always prove the token.
    #[must_use]
    pub fn pinned_only(&self) -> bool {
        self.inner.lock().is_ok_and(|session| {
            session.negotiated_protocol() == Some(oyna_pairing::PINNED_ONLY_ALPN)
        })
    }

    /// True when this connection carries a pairing exchange.
    #[must_use]
    pub fn is_pairing(&self) -> bool {
        self.inner.lock().is_ok_and(|session| session.is_pairing())
    }

    /// True when this connection is a one-off request from an unknown device.
    #[must_use]
    pub fn is_once(&self) -> bool {
        self.inner.lock().is_ok_and(|session| session.is_once())
    }

    /// The peer's identity key, once the handshake has read its certificate.
    #[must_use]
    pub fn peer_public_key(&self) -> Option<Vec<u8>> {
        self.inner
            .lock()
            .ok()
            .and_then(|session| session.peer_public_key())
            .map(|key| key.to_vec())
    }

    /// The pairing transcript's 32-byte channel binding.
    pub fn pairing_binding(&self) -> Result<Vec<u8>, CoreError> {
        Ok(lock(&self.inner)?
            .pairing_binding()
            .map_err(session_error)?
            .to_vec())
    }

    /// The long-code upgrade's 32-byte channel binding.
    pub fn upgrade_binding(&self) -> Result<Vec<u8>, CoreError> {
        Ok(lock(&self.inner)?
            .upgrade_binding()
            .map_err(session_error)?
            .to_vec())
    }

    /// The media secret and nonce for this connection.
    pub fn session_keys(&self) -> Result<SessionSecrets, CoreError> {
        let keys = lock(&self.inner)?.session_keys().map_err(session_error)?;
        Ok(SessionSecrets {
            media_secret: keys.media_secret.to_vec(),
            nonce: keys.nonce.to_vec(),
        })
    }
}

impl std::fmt::Debug for TlsSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TlsSession").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for PairingHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PairingHandle").finish_non_exhaustive()
    }
}

impl Core {
    fn lock_trust(&self) -> Result<MutexGuard<'_, oc::TrustStore>, CoreError> {
        oc::lock_trust(&self.trust).map_err(trust_error)
    }
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core")
            .field("device", &self.device_name())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
pub(crate) mod tests {
    use super::*;

    struct TestStore(oc::testing::MemoryKeyStore);

    impl PlatformKeyStore for TestStore {
        fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure> {
            use oc::KeyStore as _;
            self.0
                .seal(&plaintext)
                .map_err(|error| KeyStoreFailure::Unavailable {
                    detail: error.to_string(),
                })
        }

        fn unseal(&self, sealed: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure> {
            use oc::KeyStore as _;
            self.0
                .unseal(&sealed)
                .map_err(|error| KeyStoreFailure::Unavailable {
                    detail: error.to_string(),
                })
        }

        fn authenticate(&self, _reason: String) -> Result<(), KeyStoreFailure> {
            Ok(())
        }
    }

    pub(crate) fn device(name: &str) -> (Arc<Core>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let core = Core::new(
            Arc::new(TestStore(oc::testing::MemoryKeyStore::new())),
            dir.path().to_string_lossy().into_owned(),
            name.to_string(),
            Platform::Linux,
        )
        .unwrap();
        (core, dir)
    }

    fn pump(client: &TlsSession, server: &TlsSession) {
        let mut to_client = server.take_outgoing().unwrap();
        let mut to_server = Vec::new();
        for _ in 0..20 {
            if !to_client.is_empty() {
                to_server = client.receive(to_client.clone()).unwrap();
                to_client.clear();
            }
            if !to_server.is_empty() {
                to_client = server.receive(to_server.clone()).unwrap();
                to_server.clear();
            }
            if to_client.is_empty() && to_server.is_empty() {
                break;
            }
        }
        assert!(!client.is_handshaking() && !server.is_handshaking());
    }

    /// Plan 02 M2: the app trusts the helper's key locally, and a revoked
    /// helper cannot come back.
    #[test]
    fn add_local_sibling_trusts_once_and_refuses_revoked() {
        let (app, _app_dir) = device("Mac mini");
        let (helper, _helper_dir) = device("Login window");
        let key = helper.public_key();

        let event = app
            .add_local_sibling(key.clone(), "Oyna at login window".into(), Platform::MacOs)
            .expect("trusted locally");
        assert!(matches!(event, DeviceEvent::Paired { .. }));
        let trusted = |key: &[u8]| {
            app.trusted_devices()
                .expect("devices")
                .iter()
                .any(|device| device.public_key == key)
        };
        assert!(trusted(&key));

        // Re-installing is idempotent.
        app.add_local_sibling(key.clone(), "Oyna at login window".into(), Platform::MacOs)
            .expect("re-install");

        app.revoke(key.clone()).expect("revoked");
        assert!(!trusted(&key));
        let error = app
            .add_local_sibling(key, "Oyna at login window".into(), Platform::MacOs)
            .expect_err("revoked key stays out");
        assert!(matches!(error, CoreError::Trust(_)));
    }

    /// One TLS session between two cores, from the first ClientHello.
    fn connect(
        client_core: &Core,
        server_core: &Core,
        pairing: bool,
    ) -> (Arc<TlsSession>, Arc<TlsSession>) {
        let client = client_core.start_client_session(pairing).unwrap();
        let hello = client.take_outgoing().unwrap();
        let server = server_core.start_server_session(hello).unwrap();
        pump(&client, &server);
        (client, server)
    }

    fn exchange(from: &TlsSession, to: &TlsSession, bytes: Vec<u8>) -> Vec<u8> {
        let record = from.send(bytes).unwrap();
        assert_eq!(to.receive(record).unwrap(), Vec::<u8>::new());
        to.read(4096)
    }

    /// A keystore whose unlock blocks until the test releases it, standing in
    /// for Touch ID or a Keychain sheet: the person may take seconds to answer.
    struct SlowStore {
        inner: oc::testing::MemoryKeyStore,
        entered: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl PlatformKeyStore for SlowStore {
        fn seal(&self, plaintext: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure> {
            use oc::KeyStore as _;
            self.inner
                .seal(&plaintext)
                .map_err(|error| KeyStoreFailure::Unavailable {
                    detail: error.to_string(),
                })
        }

        fn unseal(&self, sealed: Vec<u8>) -> Result<Vec<u8>, KeyStoreFailure> {
            use oc::KeyStore as _;
            self.inner
                .unseal(&sealed)
                .map_err(|error| KeyStoreFailure::Unavailable {
                    detail: error.to_string(),
                })
        }

        fn authenticate(&self, _reason: String) -> Result<(), KeyStoreFailure> {
            let _ = self.entered.send(());
            self.release
                .lock()
                .expect("release lock")
                .recv()
                .map_err(|_| KeyStoreFailure::Denied)
        }
    }

    /// Regression: `records_for` used to unlock while holding the trust lock.
    /// The platform unlock can block on a person, and a TLS handshake on another
    /// thread needs the same lock to verify its peer's certificate, so the host
    /// deadlocked after its first session and refused every later viewer
    /// (measured on the Honor, 2026-11-01).
    #[test]
    fn records_for_unlocks_without_holding_the_trust_lock() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let host = Arc::new(
            Core::new(
                Arc::new(SlowStore {
                    inner: oc::testing::MemoryKeyStore::new(),
                    entered: entered_tx,
                    release: std::sync::Mutex::new(release_rx),
                }),
                dir.path().to_string_lossy().into_owned(),
                "Mac mini".to_string(),
                Platform::MacOs,
            )
            .unwrap(),
        );

        let peer = oc::PairedPeer {
            public_key: [7u8; 32],
            device_id: oc::DeviceId::from_bytes([7u8; 16]),
            name: "Phone".to_string(),
            platform: oc::Platform::Android,
        };
        let other = oc::PairedPeer {
            public_key: [9u8; 32],
            device_id: oc::DeviceId::from_bytes([9u8; 16]),
            name: "Laptop".to_string(),
            platform: oc::Platform::Linux,
        };
        {
            let mut trust = host.trust.lock().unwrap();
            trust
                .add_paired_without_prompt(
                    &peer,
                    oc::Platform::Android,
                    oc::DeviceKind::Personal,
                    1_000,
                )
                .unwrap();
            trust
                .add_paired_without_prompt(
                    &other,
                    oc::Platform::Linux,
                    oc::DeviceKind::Personal,
                    1_000,
                )
                .unwrap();
        }

        let worker = {
            let host = Arc::clone(&host);
            let peer_key = peer.public_key.to_vec();
            std::thread::spawn(move || host.records_for(peer_key).map(|records| records.len()))
        };

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("records_for should ask for an unlock");

        // While the prompt is open, other threads must still be able to read
        // the trust store. This is the exact wait the TLS verifier did.
        let (devices_tx, devices_rx) = mpsc::channel();
        {
            let host = Arc::clone(&host);
            std::thread::spawn(move || {
                let _ = devices_tx.send(host.trusted_devices().map(|devices| devices.len()));
            });
        }
        let devices = devices_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the trust lock must be free while the unlock prompt is open")
            .expect("trusted_devices");
        assert_eq!(devices, 2);

        release_tx.send(()).expect("release the unlock");
        let records = worker.join().unwrap().expect("records_for");
        // One introduction: the laptop, for the phone that asked.
        assert_eq!(records, 1);
    }

    #[test]
    fn ffi_sessions_pair_and_then_reconnect_without_a_code() {
        let (viewer, _viewer_dir) = device("Laptop");
        let (host, _host_dir) = device("Study PC");
        host.open_pairing_offer().unwrap();

        let (client, server) = connect(&viewer, &host, true);
        assert!(client.is_pairing() && server.is_pairing());
        assert_eq!(
            client.pairing_binding().unwrap(),
            server.pairing_binding().unwrap()
        );
        assert_eq!(
            client.peer_public_key().unwrap(),
            host.this_device().public_key
        );

        // commit -> respond -> reveal
        let initiator = viewer
            .begin_pairing_initiator(client.pairing_binding().unwrap())
            .unwrap();
        let commit = exchange(&client, &server, initiator.message.clone());
        let responder = host
            .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
            .unwrap();
        let response = exchange(&server, &client, responder.message.clone());
        let reveal = initiator.session.handle_message(response).unwrap().unwrap();
        let reveal = exchange(&client, &server, reveal);
        assert!(responder.session.handle_message(reveal).unwrap().is_none());

        // Both screens show the same code and emblem.
        assert_eq!(
            initiator.session.confirmation().unwrap().unwrap().digits,
            responder.session.confirmation().unwrap().unwrap().digits
        );

        // accept -> accept -> finish
        let confirm = initiator.session.accept(PairingChoice::Mine).unwrap();
        let confirm = exchange(&client, &server, confirm);
        responder.session.handle_message(confirm).unwrap();
        let confirm = responder.session.accept(PairingChoice::Mine).unwrap();
        let confirm = exchange(&server, &client, confirm);
        initiator.session.handle_message(confirm).unwrap();
        assert_eq!(initiator.session.tier().unwrap(), PairingChoice::Mine);
        assert_eq!(responder.session.tier().unwrap(), PairingChoice::Mine);

        viewer
            .finish_pairing(initiator.session, Platform::Linux)
            .unwrap();
        host.finish_pairing(responder.session, Platform::Linux)
            .unwrap();
        assert_eq!(viewer.trusted_devices().unwrap().len(), 1);
        assert_eq!(host.trusted_devices().unwrap().len(), 1);
        assert_eq!(host.my_devices().unwrap().len(), 1);

        // The next connection is a normal device session: no code, no pairing.
        let (client, server) = connect(&viewer, &host, false);
        assert!(!client.is_pairing());
        assert_eq!(
            client.session_keys().unwrap().media_secret,
            server.session_keys().unwrap().media_secret
        );
        assert_eq!(exchange(&client, &server, b"ping".to_vec()), b"ping");
    }

    #[test]
    fn ffi_once_pairing_connects_but_lists_nothing() {
        let (viewer, _viewer_dir) = device("Phone");
        let (host, _host_dir) = device("Study PC");
        host.open_pairing_offer().unwrap();

        let (client, server) = connect(&viewer, &host, true);
        let initiator = viewer
            .begin_pairing_initiator(client.pairing_binding().unwrap())
            .unwrap();
        let commit = exchange(&client, &server, initiator.message.clone());
        let responder = host
            .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
            .unwrap();
        let response = exchange(&server, &client, responder.message.clone());
        let reveal = initiator.session.handle_message(response).unwrap().unwrap();
        let reveal = exchange(&client, &server, reveal);
        responder.session.handle_message(reveal).unwrap();

        // The phone says "Just this once"; the panel says "Save".
        let confirm = initiator.session.accept(PairingChoice::Once).unwrap();
        let confirm = exchange(&client, &server, confirm);
        responder.session.handle_message(confirm).unwrap();
        let confirm = responder.session.accept(PairingChoice::Save).unwrap();
        let confirm = exchange(&server, &client, confirm);
        initiator.session.handle_message(confirm).unwrap();
        assert_eq!(initiator.session.tier().unwrap(), PairingChoice::Once);
        assert_eq!(responder.session.tier().unwrap(), PairingChoice::Once);

        viewer
            .finish_pairing(initiator.session, Platform::Linux)
            .unwrap();
        host.finish_pairing(responder.session, Platform::Linux)
            .unwrap();
        assert_eq!(viewer.trusted_devices().unwrap().len(), 0);
        assert_eq!(host.trusted_devices().unwrap().len(), 0);
        let viewer_key = viewer.this_device().public_key;
        assert!(host.is_once(viewer_key.clone()).unwrap());
        assert_eq!(host.once_devices().unwrap().len(), 1);

        // The session still opens without a code.
        let (client, server) = connect(&viewer, &host, false);
        assert!(!client.is_pairing());
        assert_eq!(exchange(&client, &server, b"ping".to_vec()), b"ping");

        // The host holds it while the session runs, then lets it go.
        assert!(host.begin_once(viewer_key.clone()).unwrap().is_some());
        host.end_once(viewer_key.clone()).unwrap();
        assert!(host.forget_once(viewer_key.clone()).unwrap());
        assert!(!host.is_once(viewer_key).unwrap());
    }

    #[test]
    fn advertising_code_is_stable_and_resolves_a_trusted_device() {
        let (core, _dir) = device("Mac mini");
        let key = core.advertising_key();
        assert_eq!(key.len(), 32);
        assert_eq!(key, core.advertising_key(), "the key is created once");

        let advertisement = core.advertising_code("Mac".to_string()).unwrap();
        assert_eq!(advertisement.rid.len(), 8);
        assert!(
            advertisement.label.starts_with("Mac \u{b7} "),
            "{}",
            advertisement.label
        );
        assert_eq!(advertisement.label.len(), "Mac \u{b7} ".len() + 4);

        // An unknown device's key is refused, and nothing resolves yet.
        let peer = [9u8; 32];
        assert!(
            !core
                .store_advertising_key(peer.to_vec(), key.clone())
                .unwrap()
        );
        assert_eq!(
            core.resolve_advertising_rid(advertisement.rid.clone())
                .unwrap(),
            None
        );

        // A remembered device can carry the key; today's and yesterday's rid
        // both resolve to it.
        core.remember_one_off(peer.to_vec(), "Phone".to_string(), Platform::Android)
            .unwrap();
        assert!(
            core.store_advertising_key(peer.to_vec(), key.clone())
                .unwrap()
        );
        let resolved = core
            .resolve_advertising_rid(advertisement.rid.clone())
            .unwrap()
            .expect("today's rid resolves");
        assert_eq!(resolved.public_key, peer.to_vec());
        assert_eq!(resolved.name, "Phone");

        let today = oc::utc_day(SystemTime::now());
        let yesterday = oc::rid_for_key(&key.try_into().unwrap(), today.saturating_sub(1));
        assert_eq!(
            core.resolve_advertising_rid(yesterday.to_vec())
                .unwrap()
                .map(|device| device.public_key),
            Some(peer.to_vec())
        );

        // The rid must be exactly eight bytes; a malformed one is refused.
        assert!(matches!(
            core.resolve_advertising_rid(vec![0u8; 7]),
            Err(CoreError::InvalidArgument(_))
        ));
    }

    #[test]
    fn permissions_convert_both_ways() {
        let all = Permissions {
            view: true,
            control: true,
            clipboard: true,
            files: true,
        };
        let core: oc::Permissions = all.into();
        assert_eq!(core.bits(), 15);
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

    #[test]
    fn ffi_saved_device_management_and_device_name() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(TestStore(oc::testing::MemoryKeyStore::new()));
        let core = Core::new(
            Arc::clone(&store) as Arc<dyn PlatformKeyStore>,
            dir.path().to_string_lossy().into_owned(),
            "Fallback Name".into(),
            Platform::Linux,
        )
        .unwrap();
        assert!(!core.has_chosen_name());
        assert_eq!(core.device_name(), "Fallback Name");
        assert_eq!(core.my_devices_soft_cap(), 8);

        core.set_device_name("Ali's Phone".into()).unwrap();
        assert!(core.has_chosen_name());
        assert_eq!(core.device_name(), "Ali's Phone");
        drop(core);

        // Reopening loads the saved device name rather than the fallback.
        let reopened = Core::new(
            store,
            dir.path().to_string_lossy().into_owned(),
            "Ignored Guess".into(),
            Platform::Android,
        )
        .unwrap();
        assert_eq!(reopened.device_name(), "Ali's Phone");

        let peer = vec![4u8; 32];
        reopened
            .remember_one_off(peer.clone(), "Friend's Laptop".into(), Platform::Windows)
            .unwrap();
        assert_eq!(reopened.saved_devices().unwrap().len(), 1);
        assert_eq!(reopened.my_devices().unwrap().len(), 0);
        assert!(reopened.saved_devices().unwrap()[0].ask_each_time);

        reopened.set_ask_each_time(peer.clone(), false).unwrap();
        assert!(!reopened.saved_devices().unwrap()[0].ask_each_time);

        reopened
            .set_device_nickname(peer.clone(), Some("Work PC".into()))
            .unwrap();
        assert_eq!(
            reopened.saved_devices().unwrap()[0].nickname.as_deref(),
            Some("Work PC")
        );

        reopened.promote_to_mine(peer.clone()).unwrap();
        assert_eq!(reopened.saved_devices().unwrap().len(), 0);
        assert_eq!(reopened.my_devices().unwrap().len(), 1);
        assert_eq!(reopened.my_devices().unwrap()[0].kind, DeviceKind::Personal);

        let peer2 = vec![5u8; 32];
        reopened
            .remember_one_off(peer2.clone(), "Guest".into(), Platform::Linux)
            .unwrap();
        reopened.remove_saved_device(peer2).unwrap();
        assert_eq!(reopened.saved_devices().unwrap().len(), 0);
    }

    #[test]
    fn ffi_begin_pairing_responder_works_without_preopened_offer_and_locks_out_after_five_rejections()
     {
        let (viewer, _viewer_dir) = device("Phone");
        let (host, _host_dir) = device("Study PC");

        // First interactive pairing succeeds without open_pairing_offer().
        let (client, server) = connect(&viewer, &host, true);
        let initiator = viewer
            .begin_pairing_initiator(client.pairing_binding().unwrap())
            .unwrap();
        let commit = exchange(&client, &server, initiator.message.clone());
        let responder = host
            .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
            .unwrap();
        let response = exchange(&server, &client, responder.message.clone());
        let reveal = initiator.session.handle_message(response).unwrap().unwrap();
        let reveal = exchange(&client, &server, reveal);
        assert!(responder.session.handle_message(reveal).unwrap().is_none());
        let confirm = initiator.session.accept(PairingChoice::Save).unwrap();
        let confirm = exchange(&client, &server, confirm);
        responder.session.handle_message(confirm).unwrap();
        let confirm = responder.session.accept(PairingChoice::Mine).unwrap();
        let confirm = exchange(&server, &client, confirm);
        initiator.session.handle_message(confirm).unwrap();
        assert_eq!(responder.session.tier().unwrap(), PairingChoice::Save);
        host.finish_pairing(responder.session, Platform::Linux)
            .unwrap();
        assert_eq!(host.saved_devices().unwrap().len(), 1);

        // Five rejections trigger lockout even without an explicit open_pairing_offer().
        for _ in 0..oc::MAX_REJECTIONS {
            let (client, server) = connect(&viewer, &host, true);
            let initiator = viewer
                .begin_pairing_initiator(client.pairing_binding().unwrap())
                .unwrap();
            let commit = exchange(&client, &server, initiator.message.clone());
            let responder = host
                .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
                .unwrap();
            let _ = responder.session.reject().unwrap();
        }

        let (client, server) = connect(&viewer, &host, true);
        let initiator = viewer
            .begin_pairing_initiator(client.pairing_binding().unwrap())
            .unwrap();
        let commit = exchange(&client, &server, initiator.message.clone());
        let err = host
            .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
            .unwrap_err();
        assert!(matches!(err, CoreError::Offer(_)));
    }

    /// In-process TLS only, excluding disk, user approval and network time.
    #[test]
    #[ignore = "run explicitly in release mode to measure handshake CPU time"]
    fn measure_trusted_handshakes() {
        let (viewer, _viewer_dir) = device("Phone");
        let (host, _host_dir) = device("PC");
        viewer
            .add_local_sibling(host.public_key(), "PC".into(), Platform::Windows)
            .unwrap();
        host.add_local_sibling(viewer.public_key(), "Phone".into(), Platform::Android)
            .unwrap();
        let mut full = Vec::new();
        let mut resumed = Vec::new();
        for _ in 0..101 {
            // Same identity and trust policy, fresh ticket stores for each pair.
            let settings = oc::TrustedSessionConfigs::new(
                Arc::clone(&viewer.identity),
                viewer.trust.clone(),
                &oc::Resumption::new(),
            )
            .unwrap();
            for (expected, samples) in [(false, &mut full), (true, &mut resumed)] {
                let start = std::time::Instant::now();
                let client = TlsSession {
                    inner: Mutex::new(oc::StreamSession::trusted_client(&settings).unwrap()),
                };
                let server = host
                    .start_server_session(client.take_outgoing().unwrap())
                    .unwrap();
                pump(&client, &server);
                samples.push(start.elapsed().as_micros());
                assert_eq!(client.inner.lock().unwrap().is_resumed(), expected);
                assert_eq!(server.inner.lock().unwrap().is_resumed(), expected);
            }
        }
        for (kind, mut samples) in [("full", full), ("resumed", resumed)] {
            samples.sort_unstable();
            eprintln!(
                "trusted_tls kind={kind} n=101 p50_us={} p95_us={}",
                samples[50], samples[95]
            );
        }
    }

    #[test]
    fn ffi_revoked_host_cannot_resume_or_release_data() {
        let (viewer, _viewer_dir) = device("Phone");
        let (host, _host_dir) = device("PC");
        viewer
            .add_local_sibling(host.public_key(), "PC".into(), Platform::Windows)
            .unwrap();
        host.add_local_sibling(viewer.public_key(), "Phone".into(), Platform::Android)
            .unwrap();
        let _ = connect(&viewer, &host, false);
        viewer.revoke(host.public_key()).unwrap();
        let client = viewer.start_client_session(false).unwrap();
        let server = host
            .start_server_session(client.take_outgoing().unwrap())
            .unwrap();
        assert!(client.receive(server.take_outgoing().unwrap()).is_err());
        assert!(client.inner.lock().unwrap().is_resumed());
        assert!(client.take_outgoing().is_err());
        assert!(client.session_keys().is_err());
    }

    #[test]
    fn ffi_trusted_session_supports_tls_resumption() {
        let (viewer, _viewer_dir) = device("Phone");
        let (host, _host_dir) = device("PC");

        // Pair the two devices first.
        let (client, server) = connect(&viewer, &host, true);
        let initiator = viewer
            .begin_pairing_initiator(client.pairing_binding().unwrap())
            .unwrap();
        let commit = exchange(&client, &server, initiator.message.clone());
        let responder = host
            .begin_pairing_responder(server.pairing_binding().unwrap(), commit)
            .unwrap();
        let response = exchange(&server, &client, responder.message.clone());
        let reveal = initiator.session.handle_message(response).unwrap().unwrap();
        let reveal = exchange(&client, &server, reveal);
        assert!(responder.session.handle_message(reveal).unwrap().is_none());
        let confirm = initiator.session.accept(PairingChoice::Mine).unwrap();
        let confirm = exchange(&client, &server, confirm);
        responder.session.handle_message(confirm).unwrap();
        let confirm = responder.session.accept(PairingChoice::Mine).unwrap();
        let confirm = exchange(&server, &client, confirm);
        initiator.session.handle_message(confirm).unwrap();
        viewer
            .finish_pairing(initiator.session, Platform::Windows)
            .unwrap();
        host.finish_pairing(responder.session, Platform::Android)
            .unwrap();

        // First trusted session exchanges a resumption ticket; second resumes cleanly.
        let (c1, s1) = connect(&viewer, &host, false);
        assert_eq!(exchange(&c1, &s1, b"first".to_vec()), b"first");
        let (c2, s2) = connect(&viewer, &host, false);
        assert_eq!(exchange(&c2, &s2, b"second".to_vec()), b"second");
        assert!(!c1.inner.lock().unwrap().is_resumed());
        assert!(c2.inner.lock().unwrap().is_resumed());
        assert!(s2.inner.lock().unwrap().is_resumed());
        // Keep the exporter bytes out of assertion failure messages.
        let rotated =
            c1.session_keys().unwrap().media_secret != c2.session_keys().unwrap().media_secret;
        assert!(
            rotated,
            "the resumed session must derive a fresh media secret"
        );

        host.revoke(viewer.identity.public_key().to_vec()).unwrap();
        let client = viewer.start_client_session(false).unwrap();
        let server = host
            .start_server_session(client.take_outgoing().unwrap())
            .unwrap();
        let finished = client.receive(server.take_outgoing().unwrap()).unwrap();
        assert!(client.inner.lock().unwrap().is_resumed());
        assert!(server.receive(finished).is_err());
        assert!(server.session_keys().is_err());
        assert!(
            server
                .receive(client.send(b"late".to_vec()).unwrap())
                .is_err()
        );
        assert_eq!(server.read(4096), Vec::<u8>::new());
    }
}
