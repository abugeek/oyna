//! The trust store: devices, records seen, revocations, sealed on disk.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use super::approval::{APPROVAL_LIFETIME, Approval, ApprovalRequest};
use super::once::OnceList;
use super::record::{RecordBody, SignedRecord};
use super::{
    DeviceEvent, DeviceKind, Permissions, Platform, TrustError, TrustedDevice, WakeDetails,
};
use crate::identity::{DeviceId, Identity, PUBLIC_KEY_LEN, write_atomically};
use crate::keystore::KeyStore;
use crate::pairing::{PairedPeer, validate_name};

const TRUST_FILE: &str = "trust.sealed";
const FORMAT_VERSION: u32 = 1;
const MAX_PENDING_APPROVALS: usize = 16;

type Key = [u8; PUBLIC_KEY_LEN];

/// Whether this installation belongs to a person's own group or is a shared
/// classroom panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreMode {
    Personal,
    Room,
}

#[derive(Debug)]
struct PendingApproval {
    nonce: [u8; 16],
    requester_key: Key,
    name: String,
    platform: Platform,
    expires_at: u64,
}

/// Every device this one trusts, and the records that say so.
pub struct TrustStore {
    keystore: Arc<dyn KeyStore>,
    path: PathBuf,
    mode: StoreMode,
    own_key: Key,
    own_counter: u64,
    devices: BTreeMap<Key, TrustedDevice>,
    revoked: BTreeSet<Key>,
    /// Highest counter seen per (signer, subject).
    seen: BTreeMap<(Key, Key), u64>,
    /// Revocation records to pass on to devices that connect later.
    revocations: Vec<SignedRecord>,
    /// Per peer, the fingerprint of the introduction set last sent to it in
    /// this process. A viewer that reconnects gets the same records, and asking
    /// for the unlock again for an unchanged set is both pointless and, on the
    /// Mac, a modal password prompt in the middle of a session.
    sent: BTreeMap<Key, u64>,
    pending: Vec<PendingApproval>,
    /// `1` once personal devices that predate the file-transfer grant have
    /// been upgraded. It is persisted so an explicit later downgrade is not
    /// undone on the next launch.
    files_version: u8,
    /// Devices paired "Just this once"; memory only, never persisted.
    once: OnceList,
}

impl std::fmt::Debug for TrustStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrustStore")
            .field("mode", &self.mode)
            .field("devices", &self.devices.len())
            .finish_non_exhaustive()
    }
}

// ---- stored form ----

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    room_mode: bool,
    owner: String,
    own_counter: u64,
    devices: Vec<StoredDevice>,
    revoked: Vec<String>,
    seen: Vec<StoredSeen>,
    revocations: Vec<String>,
    /// Per peer, the introduction fingerprint last delivered. Persisted so a
    /// restart does not ask the person to unlock again for an unchanged set.
    /// Older stores omit it and read as empty.
    #[serde(default)]
    sent: Vec<StoredSent>,
    /// `0` in stores written before the file-transfer grant was part of a
    /// personal device. Missing and old stores read as `0`.
    #[serde(default)]
    files_version: u8,
}

#[derive(Serialize, Deserialize)]
struct StoredSent {
    peer: String,
    fingerprint: u64,
}

#[derive(Serialize, Deserialize)]
struct StoredDevice {
    public_key: String,
    name: String,
    platform: u8,
    room: bool,
    permissions: u8,
    added_at: u64,
    introduced_by: Option<String>,
    /// Plan 17. Optional and omitted when absent, so a store that never saw
    /// wake details is byte-identical to the version-1 format and an older
    /// build reads the new file unchanged (serde ignores the unknown key).
    /// That is why `FORMAT_VERSION` does not change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wake: Option<WakeDetails>,
    /// Plan 14 PR2: the device's 32-byte advertising key, base64. Optional and
    /// omitted when absent, so a store that never received one is byte-identical
    /// to the version-1 format. An older build ignores the unknown key, so
    /// `FORMAT_VERSION` stays 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adv_key: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredSeen {
    signer: String,
    subject: String,
    counter: u64,
}

fn enc(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

fn dec_key(text: &str) -> Result<Key, TrustError> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| TrustError::Format("bad key encoding".into()))?;
    Key::try_from(bytes.as_slice()).map_err(|_| TrustError::Format("bad key length".into()))
}

fn id_of(key: &Key) -> DeviceId {
    DeviceId::from_public_key(key)
}

fn encode_advertising_key(key: &[u8; crate::advertising::ADVERTISING_KEY_LEN]) -> String {
    STANDARD.encode(key)
}

fn decode_advertising_key(
    text: &str,
) -> Result<[u8; crate::advertising::ADVERTISING_KEY_LEN], TrustError> {
    let bytes = STANDARD
        .decode(text)
        .map_err(|_| TrustError::Format("bad advertising key encoding".into()))?;
    <[u8; crate::advertising::ADVERTISING_KEY_LEN]>::try_from(bytes.as_slice())
        .map_err(|_| TrustError::Format("bad advertising key length".into()))
}

impl TrustStore {
    /// Opens the trust store in `data_dir`, creating an empty one on first use.
    ///
    /// A file that cannot be unsealed or parsed is an error, never replaced:
    /// starting empty would silently forget every trusted device.
    pub fn load_or_create(
        identity: &Identity,
        mode: StoreMode,
        keystore: Arc<dyn KeyStore>,
        data_dir: &Path,
    ) -> Result<Self, TrustError> {
        let mut own_key = [0u8; PUBLIC_KEY_LEN];
        own_key.copy_from_slice(identity.public_key());
        let path = data_dir.join(TRUST_FILE);
        let mut store = Self {
            keystore,
            path,
            mode,
            own_key,
            own_counter: 0,
            devices: BTreeMap::new(),
            revoked: BTreeSet::new(),
            seen: BTreeMap::new(),
            revocations: Vec::new(),
            sent: BTreeMap::new(),
            pending: Vec::new(),
            files_version: 1,
            once: OnceList::default(),
        };
        if store.path.exists() {
            store.read_file()?;
        } else {
            fs::create_dir_all(data_dir)?;
            store.persist()?;
        }
        Ok(store)
    }

    fn unusable(&self) -> TrustError {
        TrustError::Unusable(self.path.display().to_string())
    }

    fn read_file(&mut self) -> Result<(), TrustError> {
        let sealed = fs::read(&self.path)?;
        let json = self.keystore.unseal(&sealed).map_err(|error| {
            tracing::error!(%error, path = %self.path.display(), "cannot unseal trust store");
            self.unusable()
        })?;
        let stored: Stored = serde_json::from_slice(&json).map_err(|error| {
            tracing::error!(%error, "trust store is not valid");
            self.unusable()
        })?;
        let expected_mode = self.mode == StoreMode::Room;
        if stored.version != FORMAT_VERSION
            || stored.room_mode != expected_mode
            || dec_key(&stored.owner).ok() != Some(self.own_key)
        {
            tracing::error!("trust store belongs to another identity, mode or version");
            return Err(self.unusable());
        }
        self.load_stored(&stored).map_err(|error| {
            tracing::error!(%error, "trust store contents are invalid");
            self.unusable()
        })
    }

    fn load_stored(&mut self, stored: &Stored) -> Result<(), TrustError> {
        self.own_counter = stored.own_counter;
        let upgrade_files = stored.files_version == 0;
        for d in &stored.devices {
            let key = dec_key(&d.public_key)?;
            let mut permissions = Permissions::from_bits(d.permissions)
                .ok_or_else(|| TrustError::Format("permissions".into()))?;
            // A personal device that could already control this screen could
            // always run anything on it; file drop is an intended part of that
            // grant. Older approval records stored only view/control/clipboard,
            // so add the missing bit once instead of asking every existing
            // pair to pair again. Room devices and watch-only records keep the
            // permissions they were given.
            if upgrade_files
                && !d.room
                && permissions.contains(Permissions::CONTROL)
                && !permissions.contains(Permissions::FILES)
            {
                permissions = permissions.union(Permissions::FILES);
            }
            let introduced_by = d.introduced_by.as_deref().map(dec_key).transpose()?;
            let adv_key = d
                .adv_key
                .as_deref()
                .map(decode_advertising_key)
                .transpose()?;
            self.devices.insert(
                key,
                TrustedDevice {
                    public_key: key,
                    name: d.name.clone(),
                    platform: Platform::from_u8(d.platform),
                    kind: if d.room {
                        DeviceKind::Room
                    } else {
                        DeviceKind::Personal
                    },
                    permissions,
                    added_at: d.added_at,
                    introduced_by,
                    wake: d.wake.clone(),
                    adv_key,
                },
            );
        }
        for r in &stored.revoked {
            self.revoked.insert(dec_key(r)?);
        }
        for s in &stored.seen {
            self.seen
                .insert((dec_key(&s.signer)?, dec_key(&s.subject)?), s.counter);
        }
        for r in &stored.revocations {
            let bytes = STANDARD
                .decode(r)
                .map_err(|_| TrustError::Format("bad record encoding".into()))?;
            self.revocations.push(SignedRecord::decode(&bytes)?);
        }
        self.files_version = 1;
        // Persist the one-time upgrade so a later explicit permission change
        // is not reverted on every launch. A read-only store still works for
        // this session, and the next launch tries the upgrade again.
        if upgrade_files && let Err(error) = self.persist() {
            tracing::warn!(%error, "could not persist the file-grant upgrade");
        }
        for sent in &stored.sent {
            if let Ok(peer) = dec_key(&sent.peer) {
                self.sent.insert(peer, sent.fingerprint);
            }
        }
        Ok(())
    }

    fn persist(&self) -> Result<(), TrustError> {
        let stored = Stored {
            version: FORMAT_VERSION,
            room_mode: self.mode == StoreMode::Room,
            owner: enc(&self.own_key),
            own_counter: self.own_counter,
            devices: self
                .devices
                .values()
                .map(|d| StoredDevice {
                    public_key: enc(&d.public_key),
                    name: d.name.clone(),
                    platform: d.platform.as_u8(),
                    room: d.kind == DeviceKind::Room,
                    permissions: d.permissions.bits(),
                    added_at: d.added_at,
                    introduced_by: d.introduced_by.as_ref().map(|k| enc(k)),
                    wake: d.wake.clone(),
                    adv_key: d.adv_key.as_ref().map(encode_advertising_key),
                })
                .collect(),
            revoked: self.revoked.iter().map(|k| enc(k)).collect(),
            seen: self
                .seen
                .iter()
                .map(|((signer, subject), counter)| StoredSeen {
                    signer: enc(signer),
                    subject: enc(subject),
                    counter: *counter,
                })
                .collect(),
            revocations: self.revocations.iter().map(|r| enc(&r.encode())).collect(),
            sent: self
                .sent
                .iter()
                .map(|(peer, fingerprint)| StoredSent {
                    peer: enc(peer),
                    fingerprint: *fingerprint,
                })
                .collect(),
            files_version: self.files_version,
        };
        let json =
            serde_json::to_vec(&stored).map_err(|error| TrustError::Format(error.to_string()))?;
        let sealed = self.keystore.seal(&json)?;
        write_atomically(&self.path, &sealed)?;
        Ok(())
    }

    // ---- queries ----

    /// Every trusted device.
    #[must_use]
    pub fn devices(&self) -> Vec<TrustedDevice> {
        self.devices.values().cloned().collect()
    }

    /// A stored device, or a device paired "Just this once" whose one-time
    /// trust has not run out.
    #[must_use]
    pub fn device(&self, public_key: &Key) -> Option<&TrustedDevice> {
        self.devices
            .get(public_key)
            .or_else(|| self.once.get(public_key, Instant::now()))
    }

    /// Whether `public_key` is trusted and holds every bit of `permission`.
    /// This is what a session checks before serving a peer.
    #[must_use]
    pub fn allows(&self, public_key: &Key, permission: Permissions) -> bool {
        self.device(public_key)
            .is_some_and(|d| d.permissions.contains(permission))
    }

    /// Whether a connection from `public_key` may be accepted: a stored device
    /// that was not revoked, or a live one-time device.
    #[must_use]
    pub fn is_trusted_peer(&self, public_key: &Key) -> bool {
        if self.devices.contains_key(public_key) {
            return !self.is_revoked(public_key);
        }
        self.once.get(public_key, Instant::now()).is_some()
    }

    // ---- one-time devices ----

    /// Trusts a device paired "Just this once", in memory only. No unlock is
    /// asked and nothing is written: see the `once` module.
    ///
    /// `window` is how long the device has to start a session: the host gives
    /// [`ONCE_START_WINDOW`](super::ONCE_START_WINDOW) and extends it while the
    /// session runs; a viewer, which does not track its sessions here, gives
    /// [`ONCE_LIFETIME`](super::ONCE_LIFETIME). A device that is already
    /// stored keeps its stored trust.
    ///
    /// # Errors
    ///
    /// [`TrustError::SelfReference`] for this device's own key.
    pub fn add_once(
        &mut self,
        peer: &PairedPeer,
        platform: Platform,
        now: u64,
        window: std::time::Duration,
    ) -> Result<DeviceEvent, TrustError> {
        self.add_once_at(peer, platform, now, window, Instant::now())
    }

    pub(super) fn add_once_at(
        &mut self,
        peer: &PairedPeer,
        platform: Platform,
        now: u64,
        window: std::time::Duration,
        clock: Instant,
    ) -> Result<DeviceEvent, TrustError> {
        if peer.public_key == self.own_key {
            return Err(TrustError::SelfReference);
        }
        if self.devices.contains_key(&peer.public_key) && !self.is_revoked(&peer.public_key) {
            tracing::info!(
                device = %peer.device_id,
                "one-time pairing with a device already trusted; keeping its stored trust"
            );
            return Ok(DeviceEvent::Paired {
                device: peer.device_id,
            });
        }
        let platform = if peer.platform == Platform::Unknown {
            platform
        } else {
            peer.platform
        };
        self.once.prune(clock);
        self.once.insert(
            TrustedDevice {
                public_key: peer.public_key,
                name: peer.name.clone(),
                platform,
                kind: DeviceKind::Personal,
                // Look and control, like a remembered visitor; never clipboard
                // or files. The host still delays control as for any visitor.
                permissions: Permissions::VIEW.union(Permissions::CONTROL),
                added_at: now,
                introduced_by: None,
                wake: None,
                adv_key: None,
            },
            clock,
            window,
        );
        tracing::info!(device = %peer.device_id, "device paired just this once; not stored");
        Ok(DeviceEvent::Paired {
            device: peer.device_id,
        })
    }

    /// Whether `public_key` is trusted only "Just this once" right now.
    #[must_use]
    pub fn is_once(&self, public_key: &Key) -> bool {
        !self.devices.contains_key(public_key)
            && self.once.get(public_key, Instant::now()).is_some()
    }

    /// The live one-time devices. [`devices`](Self::devices) never lists them.
    #[must_use]
    pub fn once_devices(&self) -> Vec<TrustedDevice> {
        self.once.devices(Instant::now())
    }

    /// A session with a one-time device started. Returns how long it may run
    /// before the one-time trust ends, or `None` if it already has (or the
    /// device is stored, so the session is not a one-time one).
    pub fn begin_once(&mut self, public_key: &Key) -> Option<std::time::Duration> {
        if self.devices.contains_key(public_key) {
            return None;
        }
        self.once.begin(public_key, Instant::now())
    }

    /// A session with a one-time device ended. After the last one, the device
    /// may reconnect for [`ONCE_RECONNECT_GRACE`](super::ONCE_RECONNECT_GRACE)
    /// and is then forgotten.
    pub fn end_once(&mut self, public_key: &Key) {
        self.once.end(public_key, Instant::now());
    }

    /// Forgets a one-time device now. Returns whether there was one.
    pub fn forget_once(&mut self, public_key: &Key) -> bool {
        self.once.remove(public_key)
    }

    #[must_use]
    pub fn is_revoked(&self, public_key: &Key) -> bool {
        self.revoked.contains(public_key)
    }

    /// How to wake a trusted device, when it reported details on a session.
    #[must_use]
    pub fn wake_for(&self, public_key: &Key) -> Option<&WakeDetails> {
        self.devices.get(public_key).and_then(|d| d.wake.as_ref())
    }

    /// Stores the wake details a trusted device sent after the handshake.
    ///
    /// Returns `false` when the device is not in this store: only a trusted
    /// device's details are kept, so a one-off or introduced-but-unknown peer
    /// leaves nothing behind. No unlock is needed, because receiving trusted
    /// metadata is not a change to who is trusted.
    ///
    /// # Errors
    ///
    /// A storage failure from the sealed trust file.
    pub fn set_wake(&mut self, public_key: &Key, wake: WakeDetails) -> Result<bool, TrustError> {
        let Some(device) = self.devices.get_mut(public_key) else {
            return Ok(false);
        };
        // An empty list is the same as "no details" and keeps the stored file
        // in the old shape.
        device.wake = (!wake.interfaces.is_empty()).then_some(wake);
        self.persist()?;
        Ok(true)
    }

    /// Forgets a device's wake details but keeps the device itself.
    ///
    /// # Errors
    ///
    /// A storage failure from the sealed trust file.
    pub fn clear_wake(&mut self, public_key: &Key) -> Result<bool, TrustError> {
        let Some(device) = self.devices.get_mut(public_key) else {
            return Ok(false);
        };
        if device.wake.take().is_none() {
            return Ok(false);
        }
        self.persist()?;
        Ok(true)
    }

    /// Stores the advertising key a trusted device sent after the handshake
    /// (plan 14 PR2, OYN1 type 29).
    ///
    /// Returns `false` when the device is not in this store: only a trusted
    /// device's key is kept, so a one-off or unauthenticated peer leaves
    /// nothing behind. No unlock is needed, because receiving trusted metadata
    /// is not a change to who is trusted.
    ///
    /// # Errors
    ///
    /// A storage failure from the sealed trust file.
    pub fn set_advertising_key(
        &mut self,
        public_key: &Key,
        key: [u8; crate::advertising::ADVERTISING_KEY_LEN],
    ) -> Result<bool, TrustError> {
        let Some(device) = self.devices.get_mut(public_key) else {
            return Ok(false);
        };
        if device.adv_key == Some(key) {
            return Ok(true);
        }
        device.adv_key = Some(key);
        self.persist()?;
        Ok(true)
    }

    /// The advertising key stored for a trusted device, if it has sent one.
    #[must_use]
    pub fn advertising_key_for(
        &self,
        public_key: &Key,
    ) -> Option<[u8; crate::advertising::ADVERTISING_KEY_LEN]> {
        self.devices.get(public_key).and_then(|d| d.adv_key)
    }

    /// The trusted device whose advertising key produced `rid`, checking
    /// today's and yesterday's value (plan 14 PR2).
    #[must_use]
    pub fn device_for_rid(&self, rid: &[u8], now: std::time::SystemTime) -> Option<&TrustedDevice> {
        self.devices.values().find(|device| {
            device
                .adv_key
                .is_some_and(|key| crate::advertising::rid_matches(&key, rid, now))
        })
    }

    // ---- adding and changing ----

    /// Records a device the person just paired with and confirmed.
    ///
    /// Asks for the device unlock first. A direct pairing also clears an
    /// earlier revocation of the same key, here only.
    pub fn add_paired(
        &mut self,
        peer: &PairedPeer,
        platform: Platform,
        kind: DeviceKind,
        now: u64,
    ) -> Result<DeviceEvent, TrustError> {
        self.authenticate("Add a device")?;
        self.add_paired_without_prompt(peer, platform, kind, now)
    }

    /// Asks the platform for the person's presence without holding the store
    /// lock. Callers use this before a mutating operation that needs an unlock.
    pub fn authenticate(&self, reason: &str) -> Result<(), TrustError> {
        Ok(self.keystore.authenticate(reason)?)
    }

    /// Adds a device after the caller has already unlocked. Keeping the prompt
    /// outside the store lock lets a second session proceed while the person
    /// answers the biometric dialog.
    pub fn add_paired_without_prompt(
        &mut self,
        peer: &PairedPeer,
        platform: Platform,
        kind: DeviceKind,
        now: u64,
    ) -> Result<DeviceEvent, TrustError> {
        if self.mode == StoreMode::Room && kind == DeviceKind::Personal {
            return Err(TrustError::RoomStore);
        }
        if peer.public_key == self.own_key {
            return Err(TrustError::SelfReference);
        }
        // The pairing messages announce the peer's platform; the argument is
        // kept for callers that learn it another way (the upgrade exchange).
        let platform = if peer.platform == Platform::Unknown {
            platform
        } else {
            peer.platform
        };
        let permissions = match kind {
            DeviceKind::Personal => Permissions::ALL_PERSONAL,
            DeviceKind::Room => Permissions::ROOM,
        };
        self.revoked.remove(&peer.public_key);
        self.devices.insert(
            peer.public_key,
            TrustedDevice {
                public_key: peer.public_key,
                name: peer.name.clone(),
                platform,
                kind,
                permissions,
                added_at: now,
                introduced_by: None,
                wake: None,
                adv_key: None,
            },
        );
        self.persist()?;
        tracing::info!(device = %peer.device_id, ?kind, "device paired");
        Ok(DeviceEvent::Paired {
            device: peer.device_id,
        })
    }

    /// Changes what a personal device may do. Room permissions are fixed.
    pub fn set_permissions(
        &mut self,
        public_key: &Key,
        permissions: Permissions,
    ) -> Result<(), TrustError> {
        let device = self
            .devices
            .get_mut(public_key)
            .ok_or(TrustError::UnknownDevice)?;
        if device.kind == DeviceKind::Room {
            return Err(TrustError::RoomDevice);
        }
        device.permissions = permissions.intersect(Permissions::ALL_PERSONAL);
        self.persist()
    }

    // ---- records ----

    fn personal_signer(&self, signer: &Key) -> Result<&TrustedDevice, TrustError> {
        self.devices
            .get(signer)
            .filter(|d| d.kind == DeviceKind::Personal)
            .ok_or(TrustError::NotTrusted)
    }

    fn next_counter(&mut self) -> u64 {
        self.own_counter += 1;
        self.own_counter
    }

    /// Introductions for `peer` about this device's other personal devices,
    /// plus the revocations this device knows. Asks for the unlock first.
    pub fn records_for(
        &mut self,
        peer: &Key,
        identity: &Identity,
        now: u64,
    ) -> Result<Vec<SignedRecord>, TrustError> {
        let Some(fingerprint) = self.introduction_fingerprint(peer)? else {
            return Ok(Vec::new());
        };
        if self.sent.get(peer) == Some(&fingerprint) {
            return Ok(Vec::new());
        }
        match self.keystore.authenticate("Introduce your devices") {
            Ok(()) => self.records_for_without_prompt(peer, identity, now),
            Err(error) => {
                // If the user denied or canceled the prompt (e.g. headless, away from
                // host, or explicit cancel), record that we have already handled this
                // fingerprint for this peer so back-to-back connections or reconnects
                // do not re-prompt in a loop.
                self.sent.insert(*peer, fingerprint);
                let _ = self.persist();
                Err(error.into())
            }
        }
    }

    /// Whether [`records_for`](Self::records_for) would send anything this
    /// peer has not already received in this process, without asking for an
    /// unlock. A caller that holds a lock around the store uses this to decide
    /// whether unlocking is needed *before* it blocks on a person; see
    /// `Core::records_for` in `oyna-core-ffi`.
    pub fn has_pending_introductions(&self, peer: &Key) -> Result<bool, TrustError> {
        let Some(fingerprint) = self.introduction_fingerprint(peer)? else {
            return Ok(false);
        };
        Ok(self.sent.get(peer) != Some(&fingerprint))
    }

    /// Stable over the *set* a peer would receive, not over the counters: two
    /// reconnects with the same devices must produce the same number.
    fn introduction_fingerprint(&self, peer: &Key) -> Result<Option<u64>, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        self.personal_signer(peer)?;
        let subjects: Vec<&Key> = self
            .devices
            .values()
            .filter(|d| {
                d.kind == DeviceKind::Personal
                    && d.public_key != *peer
                    && d.public_key != self.own_key
            })
            .map(|d| &d.public_key)
            .collect();
        if subjects.is_empty() && self.revocations.is_empty() {
            return Ok(None);
        }
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for key in subjects {
            hash = hash_bytes(hash, key);
        }
        for record in &self.revocations {
            let subject = record.subject();
            hash = hash_bytes(hash, &record.signer);
            hash = hash_bytes(hash, &subject);
            hash = hash_bytes(hash, &record.counter.to_le_bytes());
        }
        Ok(Some(hash))
    }

    /// Signs the introductions after the caller has already unlocked, mirroring
    /// [`add_paired_without_prompt`](Self::add_paired_without_prompt).
    ///
    /// The unlock must happen outside the store lock: `records_for` runs at the
    /// start of every session, and the platform unlock can block on a person
    /// (Touch ID or a Keychain prompt) while a TLS handshake on another thread
    /// needs the same lock to verify its peer. Holding it across the callback
    /// deadlocked the host after the first session on 2026-11-01.
    pub fn records_for_without_prompt(
        &mut self,
        peer: &Key,
        identity: &Identity,
        now: u64,
    ) -> Result<Vec<SignedRecord>, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        self.personal_signer(peer)?;
        let subjects: Vec<TrustedDevice> = self
            .devices
            .values()
            .filter(|d| {
                d.kind == DeviceKind::Personal
                    && d.public_key != *peer
                    && d.public_key != self.own_key
            })
            .cloned()
            .collect();
        if subjects.is_empty() && self.revocations.is_empty() {
            return Ok(Vec::new());
        }
        let fingerprint = self.introduction_fingerprint(peer)?;
        let mut records = Vec::with_capacity(subjects.len() + self.revocations.len());
        for subject in subjects {
            let counter = self.next_counter();
            records.push(SignedRecord::sign(
                identity,
                counter,
                now,
                RecordBody::Introduction {
                    subject: subject.public_key,
                    name: subject.name,
                    platform: subject.platform,
                },
            ));
        }
        records.extend(self.revocations.iter().cloned());
        if let Some(fingerprint) = fingerprint {
            self.sent.insert(*peer, fingerprint);
        }
        self.persist()?;
        Ok(records)
    }

    /// The platform keystore, so a caller can unlock before taking this store's
    /// lock. Cloning the handle is cheap and touches no store state.
    pub fn keystore(&self) -> Arc<dyn KeyStore> {
        Arc::clone(&self.keystore)
    }

    /// Applies a record received from a peer.
    ///
    /// Returns what the UI should show, or `None` when the record changed
    /// nothing (the subject was already known).
    pub fn apply_record(
        &mut self,
        record: &SignedRecord,
        now: u64,
    ) -> Result<Option<DeviceEvent>, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        if !record.verify_signature() {
            return Err(TrustError::BadSignature);
        }
        let signer = self.personal_signer(&record.signer)?;
        let inherited = signer.permissions;
        let subject = record.subject();
        let seen_key = (record.signer, subject);
        if self
            .seen
            .get(&seen_key)
            .is_some_and(|&last| record.counter <= last)
        {
            return Err(TrustError::Replay);
        }
        if subject == self.own_key {
            return Err(TrustError::SelfReference);
        }
        match &record.body {
            RecordBody::Introduction { name, platform, .. } => {
                if self.revoked.contains(&subject) {
                    return Err(TrustError::Revoked);
                }
                if let Some(existing) = self.devices.get(&subject) {
                    if existing.kind == DeviceKind::Room {
                        return Err(TrustError::RoomDevice);
                    }
                    self.seen.insert(seen_key, record.counter);
                    self.persist()?;
                    return Ok(None);
                }
                validate_name(name).map_err(|_| TrustError::Malformed("device name"))?;
                self.devices.insert(
                    subject,
                    TrustedDevice {
                        public_key: subject,
                        name: name.clone(),
                        platform: *platform,
                        kind: DeviceKind::Personal,
                        permissions: inherited.intersect(Permissions::ALL_PERSONAL),
                        added_at: now,
                        introduced_by: Some(record.signer),
                        wake: None,
                        adv_key: None,
                    },
                );
                self.seen.insert(seen_key, record.counter);
                self.persist()?;
                tracing::info!(device = %id_of(&subject), by = %id_of(&record.signer), "device introduced");
                Ok(Some(DeviceEvent::Introduced {
                    device: id_of(&subject),
                    introduced_by: id_of(&record.signer),
                }))
            }
            RecordBody::Revocation { .. } => {
                if self
                    .devices
                    .get(&subject)
                    .is_some_and(|d| d.kind == DeviceKind::Room)
                {
                    return Err(TrustError::RoomDevice);
                }
                self.devices.remove(&subject);
                self.revoked.insert(subject);
                self.seen.insert(seen_key, record.counter);
                self.keep_revocation(record.clone());
                self.persist()?;
                tracing::info!(device = %id_of(&subject), by = %id_of(&record.signer), "device revoked");
                Ok(Some(DeviceEvent::Revoked {
                    device: id_of(&subject),
                }))
            }
        }
    }

    fn keep_revocation(&mut self, record: SignedRecord) {
        self.revocations
            .retain(|r| !(r.signer == record.signer && r.subject() == record.subject()));
        self.revocations.push(record);
    }

    /// Removes a personal device from the group everywhere. Returns the signed
    /// record to send to every other device. Asks for the unlock first.
    pub fn revoke(
        &mut self,
        subject: &Key,
        identity: &Identity,
        now: u64,
    ) -> Result<SignedRecord, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        if *subject == self.own_key {
            return Err(TrustError::SelfReference);
        }
        if self
            .devices
            .get(subject)
            .is_some_and(|d| d.kind == DeviceKind::Room)
        {
            return Err(TrustError::RoomDevice);
        }
        self.keystore.authenticate("Remove a device")?;
        let counter = self.next_counter();
        let record = SignedRecord::sign(
            identity,
            counter,
            now,
            RecordBody::Revocation { subject: *subject },
        );
        self.devices.remove(subject);
        self.once.remove(subject);
        self.revoked.insert(*subject);
        self.keep_revocation(record.clone());
        self.persist()?;
        tracing::info!(device = %id_of(subject), "device revoked locally");
        Ok(record)
    }

    /// The Undo on the "X was added by Y" notice: revokes the device.
    pub fn undo_introduction(
        &mut self,
        subject: &Key,
        identity: &Identity,
        now: u64,
    ) -> Result<SignedRecord, TrustError> {
        let device = self.devices.get(subject).ok_or(TrustError::UnknownDevice)?;
        if device.introduced_by.is_none() {
            return Err(TrustError::NotIntroduced);
        }
        self.revoke(subject, identity, now)
    }

    // ---- room pairings ----

    /// Every room pairing, for the room admin's list.
    #[must_use]
    pub fn room_devices(&self) -> Vec<TrustedDevice> {
        self.devices
            .values()
            .filter(|d| d.kind == DeviceKind::Room)
            .cloned()
            .collect()
    }

    /// Forgets one room pairing.
    pub fn forget_room_device(&mut self, public_key: &Key) -> Result<(), TrustError> {
        match self.devices.get(public_key) {
            Some(d) if d.kind == DeviceKind::Room => {}
            Some(_) => return Err(TrustError::NotTrusted),
            None => return Err(TrustError::UnknownDevice),
        }
        self.devices.remove(public_key);
        self.persist()
    }

    /// Forgets every room pairing; returns how many. The app asks for the room
    /// admin PIN before calling this.
    pub fn clear_room_devices(&mut self) -> Result<usize, TrustError> {
        let before = self.devices.len();
        self.devices.retain(|_, d| d.kind != DeviceKind::Room);
        let removed = before - self.devices.len();
        self.persist()?;
        tracing::info!(removed, "room pairings cleared");
        Ok(removed)
    }

    // ---- approvals for headless hosts ----

    /// Headless host: a device not yet trusted asks for access. Returns the
    /// request to show on the owner's other devices.
    pub fn request_approval(
        &mut self,
        requester_key: Key,
        name: &str,
        platform: Platform,
        now: u64,
    ) -> Result<ApprovalRequest, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        validate_name(name).map_err(|_| TrustError::Malformed("device name"))?;
        if self.revoked.contains(&requester_key) {
            return Err(TrustError::Revoked);
        }
        let mut nonce = [0u8; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| TrustError::Crypto)?;
        self.pending.retain(|p| p.expires_at > now);
        if self.pending.len() >= MAX_PENDING_APPROVALS {
            self.pending.remove(0);
        }
        let expires_at = now + APPROVAL_LIFETIME.as_secs();
        self.pending.push(PendingApproval {
            nonce,
            requester_key,
            name: name.to_owned(),
            platform,
            expires_at,
        });
        Ok(ApprovalRequest {
            host_key: self.own_key,
            requester_key,
            requester_name: name.to_owned(),
            requester_platform: platform,
            nonce,
            expires_at,
        })
    }

    /// Approving device: signs an answer to a request about a host it trusts.
    /// Asks for the unlock first.
    pub fn approve(
        &self,
        request: &ApprovalRequest,
        permissions: Permissions,
        identity: &Identity,
        now: u64,
    ) -> Result<Approval, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        self.personal_signer(&request.host_key)?;
        if now >= request.expires_at {
            return Err(TrustError::ApprovalExpired);
        }
        self.keystore
            .authenticate("Let a device use your computer")?;
        Ok(Approval::sign(
            identity,
            request,
            permissions.intersect(Permissions::ALL_PERSONAL),
        ))
    }

    /// Headless host: accepts an approval signed by a device it trusts.
    pub fn apply_approval(
        &mut self,
        approval: &Approval,
        now: u64,
    ) -> Result<DeviceEvent, TrustError> {
        if self.mode == StoreMode::Room {
            return Err(TrustError::RoomStore);
        }
        if approval.host_key != self.own_key {
            return Err(TrustError::UnknownApproval);
        }
        if !approval.verify_signature() {
            return Err(TrustError::BadSignature);
        }
        let granted_by = self.personal_signer(&approval.approver)?.permissions;
        let index = self
            .pending
            .iter()
            .position(|p| p.nonce == approval.nonce && p.requester_key == approval.requester_key)
            .ok_or(TrustError::UnknownApproval)?;
        let pending = self.pending.remove(index);
        if now >= pending.expires_at {
            return Err(TrustError::ApprovalExpired);
        }
        let permissions = approval
            .permissions
            .intersect(granted_by)
            .intersect(Permissions::ALL_PERSONAL);
        self.devices.insert(
            pending.requester_key,
            TrustedDevice {
                public_key: pending.requester_key,
                name: pending.name,
                platform: pending.platform,
                kind: DeviceKind::Personal,
                permissions,
                added_at: now,
                introduced_by: Some(approval.approver),
                wake: None,
                adv_key: None,
            },
        );
        self.persist()?;
        tracing::info!(device = %id_of(&pending.requester_key), by = %id_of(&approval.approver), "device approved");
        Ok(DeviceEvent::Introduced {
            device: id_of(&pending.requester_key),
            introduced_by: id_of(&approval.approver),
        })
    }
}

#[cfg(test)]
mod tests;

/// FNV-1a over bytes, for the introduction fingerprint. Not a security
/// boundary: it only answers "is this the same set we already sent?".
fn hash_bytes(mut hash: u64, bytes: &[u8]) -> u64 {
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}
