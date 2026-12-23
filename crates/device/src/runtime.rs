//! A device's identity and trust store, and the prompt for comparing codes.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use oyna_core::{
    DEVICE_NAME_FILE, DeviceEvent, DeviceId, DeviceKind, EMBLEM_SEED_LEN, Identity, KeyStore,
    KeyStoreError, Message, NameUpdate, PairedPeer, PairingSession, PairingTier, PeerPolicy,
    PeerVerification, Platform, Resumption, TrustError, TrustStore, client_config_with,
    has_chosen_name, load_device_name, save_device_name,
};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::{DeviceError, frame};

/// This installation's identity and trust store.
#[derive(Debug)]
pub struct DeviceRuntime {
    identity: Arc<Identity>,
    trust: Arc<Mutex<TrustStore>>,
    key_store: Arc<dyn KeyStore>,
    data_dir: PathBuf,
    name: Mutex<String>,
    name_counter: Mutex<u64>,
    platform: Platform,
    /// TLS 1.3 tickets this runtime keeps: the host side's issued sessions and
    /// the viewer side's tickets for hosts it may resume (plan 18 SC1).
    resumption: Resumption,
    /// The device-session client configuration, built once.
    ///
    /// Rustls refuses to resume a session across a different
    /// `ServerCertVerifier` or `ResolvesClientCert` instance, so a fresh
    /// configuration per connect would never resume. The trust policy inside
    /// it reads the live store, so caching the configuration does not cache the
    /// trust decision.
    client_config: Mutex<Option<Arc<rustls::ClientConfig>>>,
}

impl DeviceRuntime {
    /// Opens (or creates) the identity and trust store in `data_dir`, sealed
    /// through `key_store`. Uses the person's chosen device name if stored in
    /// `data_dir`, otherwise `fallback_name`.
    pub fn open(
        data_dir: &Path,
        key_store: Arc<dyn KeyStore>,
        fallback_name: &str,
        platform: Platform,
    ) -> Result<Self, DeviceError> {
        let identity = Identity::load_or_create(&*key_store, data_dir)?;
        let trust = TrustStore::load_or_create(&identity, Arc::clone(&key_store), data_dir)?;
        let name = load_device_name(data_dir).unwrap_or_else(|| fallback_name.to_owned());
        let name_counter = initial_name_counter(data_dir);
        let resumption = Resumption::new();
        // Clean up any legacy plaintext tickets.json file so PSKs never sit on
        // disk unencrypted.
        let legacy_tickets = data_dir.join("tickets.json");
        if legacy_tickets.exists() {
            let _ = std::fs::remove_file(&legacy_tickets);
        }
        // Single-use across restarts: read, immediately delete, unseal through
        // `key_store`, and subtract elapsed wall-clock time from each TTL.
        let tickets_file = data_dir.join("tickets.sealed");
        if tickets_file.exists() {
            let sealed = std::fs::read(&tickets_file);
            let _ = std::fs::remove_file(&tickets_file);
            if let Ok(sealed) = sealed
                && let Ok(plain) = key_store.unseal(&sealed)
                && let Ok((saved_at, mut tickets)) =
                    serde_json::from_slice::<(u64, Vec<oyna_core::ExportedServerTicket>)>(&plain)
            {
                let elapsed = now_secs().saturating_sub(saved_at);
                for ticket in &mut tickets {
                    ticket.remaining_secs = ticket.remaining_secs.saturating_sub(elapsed);
                }
                tickets.retain(|ticket| ticket.remaining_secs > 0);
                resumption.import_server_tickets(tickets);
            }
        }
        Ok(Self {
            identity: Arc::new(identity),
            trust: Arc::new(Mutex::new(trust)),
            key_store,
            data_dir: data_dir.to_path_buf(),
            name: Mutex::new(name),
            name_counter: Mutex::new(name_counter),
            platform,
            resumption,
            client_config: Mutex::new(None),
        })
    }

    /// Opens the runtime with the Windows DPAPI key store.
    #[cfg(windows)]
    pub fn open_windows(data_dir: &Path, fallback_name: &str) -> Result<Self, DeviceError> {
        Self::open(
            data_dir,
            Arc::new(crate::DpapiKeyStore),
            fallback_name,
            Platform::Windows,
        )
    }

    #[must_use]
    pub fn identity(&self) -> &Arc<Identity> {
        &self.identity
    }

    #[must_use]
    pub fn trust(&self) -> &Arc<Mutex<TrustStore>> {
        &self.trust
    }

    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    #[must_use]
    pub fn name(&self) -> String {
        self.device_name()
    }

    #[must_use]
    pub fn device_name(&self) -> String {
        self.name
            .lock()
            .map_or_else(|e| e.into_inner().clone(), |n| n.clone())
    }

    #[must_use]
    pub fn has_chosen_name(&self) -> bool {
        has_chosen_name(&self.data_dir)
    }

    /// Validates, persists, and updates the person's chosen device name.
    pub fn set_device_name(&self, name: &str) -> Result<(), DeviceError> {
        save_device_name(&self.data_dir, name)?;
        if let Ok(mut guard) = self.name.lock() {
            name.clone_into(&mut guard);
        }
        if let Ok(mut counter) = self.name_counter.lock() {
            *counter = counter.saturating_add(1).max(now_millis());
        }
        Ok(())
    }

    /// Signs a [`NameUpdate`] when a chosen device name has been saved, or
    /// returns `Ok(None)` if the device is still using its fallback guess.
    pub fn sign_name_update(&self) -> Result<Option<NameUpdate>, DeviceError> {
        if !self.has_chosen_name() {
            return Ok(None);
        }
        let counter = self.name_counter.lock().map_or(1, |guard| (*guard).max(1));
        let name = self.device_name();
        Ok(Some(NameUpdate::sign(&self.identity, &name, counter)?))
    }

    /// Verifies and applies a signed [`NameUpdate`] received from `peer_key`.
    pub fn apply_name_update(
        &self,
        peer_key: &[u8; 32],
        bytes: &[u8],
    ) -> Result<bool, DeviceError> {
        let update = NameUpdate::decode(bytes)?;
        Ok(self.lock_trust()?.apply_name_update(peer_key, &update)?)
    }

    #[must_use]
    pub fn platform(&self) -> Platform {
        self.platform
    }

    /// This device's advertising key (plan 14 A). A host sends it to devices it
    /// already trusts; its daily `rid` is derived from it.
    #[must_use]
    pub fn advertising_key(&self) -> &oyna_core::AdvertisingKey {
        self.identity.advertising_key()
    }

    /// The TLS resumption state of this runtime: one client ticket cache and
    /// one server ticket store, shared by every connection it opens or serves.
    #[must_use]
    pub fn resumption(&self) -> &Resumption {
        &self.resumption
    }

    /// Persists active unexpired server session tickets sealed via `key_store`
    /// to `tickets.sealed` in `data_dir` so returning trusted viewers can resume
    /// across host restarts without leaving plaintext TLS PSKs on disk.
    pub fn persist_tickets(&self, data_dir: &Path) -> Result<(), DeviceError> {
        let tickets = self.resumption.export_server_tickets();
        let tickets_file = data_dir.join("tickets.sealed");
        let legacy_file = data_dir.join("tickets.json");
        if legacy_file.exists() {
            let _ = std::fs::remove_file(&legacy_file);
        }
        if tickets.is_empty() {
            if tickets_file.exists() {
                let _ = std::fs::remove_file(&tickets_file);
            }
            return Ok(());
        }
        let json = serde_json::to_vec(&(now_secs(), tickets))
            .map_err(|_| DeviceError::Protocol("failed to serialize tickets"))?;
        let sealed = self
            .key_store
            .seal(&json)
            .map_err(|_| DeviceError::Protocol("failed to seal tickets"))?;
        let tmp = data_dir.join(format!("tickets.sealed.tmp.{}", std::process::id()));
        std::fs::write(&tmp, sealed)?;
        std::fs::rename(&tmp, &tickets_file)?;
        Ok(())
    }

    /// The client configuration every device session uses.
    ///
    /// Built on first use and reused after that, because TLS 1.3 resumption
    /// only works when the verifier and certificate resolver are the same
    /// instances the ticket was issued under. The peer policy inside it is the
    /// shared trust store, not a snapshot, so a revocation between two
    /// connections still applies.
    pub(crate) fn session_client_config(&self) -> Result<Arc<rustls::ClientConfig>, DeviceError> {
        let mut slot = self
            .client_config
            .lock()
            .map_err(|_| DeviceError::Protocol("client configuration lock poisoned"))?;
        if let Some(config) = slot.as_ref() {
            return Ok(Arc::clone(config));
        }
        let policy: Arc<dyn PeerPolicy> = self.trust.clone();
        let config = client_config_with(
            &self.identity,
            PeerVerification::Trusted(policy),
            &self.resumption,
        )?;
        *slot = Some(Arc::clone(&config));
        Ok(config)
    }

    fn lock_trust(&self) -> Result<std::sync::MutexGuard<'_, TrustStore>, DeviceError> {
        Ok(oyna_core::lock_trust(&self.trust)?)
    }

    /// Stores a device the person just confirmed (asks for the unlock first).
    pub(crate) fn add_peer(
        &self,
        peer: &PairedPeer,
        platform: Platform,
        kind: DeviceKind,
        reason: &str,
    ) -> Result<DeviceEvent, DeviceError> {
        self.unlock(reason)?;
        Ok(self
            .lock_trust()?
            .add_paired_without_prompt(peer, platform, kind, now_secs())?)
    }

    /// Stores the device of a long-code upgrade. A device that is already
    /// trusted keeps the permissions it has.
    /// Trusts a device paired "Just this once" in memory only: no unlock, and
    /// nothing written. See `TrustStore::add_once` for `window`.
    pub(crate) fn add_once_peer(
        &self,
        peer: &PairedPeer,
        window: std::time::Duration,
    ) -> Result<DeviceEvent, DeviceError> {
        Ok(self
            .lock_trust()?
            .add_once(peer, peer.platform, now_secs(), window)?)
    }

    /// Whether `peer_key` is trusted only "Just this once" right now.
    #[must_use]
    pub fn is_once(&self, peer_key: &[u8; 32]) -> bool {
        self.trust.lock().is_ok_and(|trust| trust.is_once(peer_key))
    }

    /// A session with a one-time device started; returns how long it may run,
    /// or `None` when the device is not (or no longer) a one-time device.
    #[must_use]
    pub fn begin_once(&self, peer_key: &[u8; 32]) -> Option<std::time::Duration> {
        self.trust
            .lock()
            .ok()
            .and_then(|mut trust| trust.begin_once(peer_key))
    }

    /// A session with a one-time device ended.
    pub fn end_once(&self, peer_key: &[u8; 32]) {
        if let Ok(mut trust) = self.trust.lock() {
            trust.end_once(peer_key);
        } else {
            tracing::warn!("trust store lock poisoned; one-time device not released");
        }
    }

    /// Forgets a one-time device now. Returns whether there was one.
    pub fn forget_once(&self, peer_key: &[u8; 32]) -> bool {
        self.trust
            .lock()
            .is_ok_and(|mut trust| trust.forget_once(peer_key))
    }

    pub(crate) fn add_upgraded(
        &self,
        peer: &PairedPeer,
        platform: Platform,
    ) -> Result<(), DeviceError> {
        if self.lock_trust()?.device(&peer.public_key).is_some() {
            return Ok(());
        }
        // `add_upgraded` runs mid-handshake after the client already proved
        // possession of the pinned pairing key; blocking on a modal OS unlock
        // stalls the host past the client's 5 s handshake timeout.
        let mut trust = self.lock_trust()?;
        if trust.device(&peer.public_key).is_none() {
            trust.add_paired_without_prompt(peer, platform, DeviceKind::Saved, now_secs())?;
        }
        Ok(())
    }

    /// Stores a one-off visitor after the host person chose to remember it.
    /// Asks for the device unlock first, then adds it as a Saved device.
    pub fn remember_one_off(
        &self,
        public_key: [u8; 32],
        name: &str,
        platform: Platform,
    ) -> Result<DeviceEvent, DeviceError> {
        self.unlock("Save this device")?;
        let peer = PairedPeer {
            public_key,
            device_id: DeviceId::from_public_key(&public_key),
            name: name.to_owned(),
            platform,
        };
        let mut trust = self.lock_trust()?;
        Ok(trust.add_paired_without_prompt(&peer, platform, DeviceKind::Saved, now_secs())?)
    }

    /// Promotes a locally Saved device to My Devices without prompting (after
    /// peer-confirmed `TierUpgradeRequest`/`TierUpgradeAccept` or local unlock).
    pub fn promote_to_mine_without_prompt(
        &self,
        public_key: &[u8; 32],
    ) -> Result<DeviceEvent, DeviceError> {
        Ok(self
            .lock_trust()?
            .promote_to_mine_without_prompt(public_key)?)
    }

    /// Promotes a locally Saved device to My Devices, prompting for OS unlock first.
    pub fn promote_to_mine(&self, public_key: &[u8; 32]) -> Result<DeviceEvent, DeviceError> {
        self.unlock("Add to My Devices")?;
        self.promote_to_mine_without_prompt(public_key)
    }

    /// Trusts a device this machine paired locally, without a network
    /// handshake (plan 02: the user-session app and the login-window helper).
    ///
    /// Asks for the platform unlock like any pairing. A revoked key stays
    /// revoked: the person has to clear that explicitly, so a stolen helper
    /// identity cannot re-add itself by reinstalling.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Trust`] when the unlock fails, the key is revoked, the
    /// key is this device's own, or the store refuses the change.
    pub fn add_local_sibling(
        &self,
        public_key: [u8; 32],
        name: &str,
        platform: Platform,
    ) -> Result<DeviceEvent, DeviceError> {
        self.unlock("Trust a device on this Mac")?;
        let mut trust = self.lock_trust()?;
        if trust.is_revoked(&public_key) {
            return Err(oyna_core::TrustError::Revoked.into());
        }
        let peer = PairedPeer {
            public_key,
            device_id: DeviceId::from_public_key(&public_key),
            name: name.to_owned(),
            platform,
        };
        Ok(trust.add_paired_without_prompt(&peer, platform, DeviceKind::Personal, now_secs())?)
    }

    /// Removes a device from this running runtime: a Saved one is dropped,
    /// one of My Devices is revoked so the rest of the group learns too.
    ///
    /// The running host must do this itself. A second handle on the same
    /// folder changes the file but not this runtime's copy, so the device
    /// kept connecting and the next save here brought it back.
    ///
    /// Returns `false` when the device was not trusted here.
    ///
    /// # Errors
    ///
    /// [`DeviceError::Trust`] when the unlock fails or the store refuses.
    pub fn forget(&self, public_key: &[u8; 32]) -> Result<bool, DeviceError> {
        let mut trust = self.lock_trust()?;
        match trust.device(public_key).map(|device| device.kind) {
            None => Ok(false),
            Some(DeviceKind::Saved) => {
                trust.remove_saved_device(public_key)?;
                Ok(true)
            }
            Some(_) => {
                trust.revoke(public_key, &self.identity, now_secs())?;
                Ok(true)
            }
        }
    }

    /// Whether `public_key` is still one of this device's trusted devices.
    /// A session checks this so a device removed mid-session is cut off.
    #[must_use]
    pub fn still_trusts(&self, public_key: &[u8; 32]) -> bool {
        self.lock_trust()
            .is_ok_and(|trust| !trust.is_revoked(public_key) && trust.device(public_key).is_some())
    }

    #[cfg(test)]
    pub(crate) fn public_key(&self) -> [u8; 32] {
        let mut key = [0u8; 32];
        key.copy_from_slice(self.identity.public_key());
        key
    }

    /// The signed introductions and revocations this device should send to
    /// `peer_key` on a session. Asks for the unlock, as sending records does.
    pub fn records_for(&self, peer_key: &[u8; 32]) -> Result<Vec<Vec<u8>>, DeviceError> {
        // Unlock before taking the trust lock, and only when there is something
        // to send. The unlock can wait on a person (Windows Hello, Touch ID)
        // for as long as they take, while the TLS handshake of every other
        // session needs this same lock to check its peer. Holding it across the
        // prompt made every later viewer hang in the handshake (Mac to Windows
        // rig, 2026-11-09; the same bug as `Core::records_for` on 2026-11-01).
        let pending = self.lock_trust()?.has_pending_introductions(peer_key)?;
        if !pending {
            return Ok(Vec::new());
        }
        if let Err(error) = self.unlock("Introduce your devices") {
            // Only a no is remembered. Where nobody can be asked, as on an
            // iPhone that shares its screen, it asks another time.
            let said_no = matches!(
                error,
                DeviceError::Trust(TrustError::KeyStore(KeyStoreError::Denied))
            );
            if said_no && let Ok(mut trust) = self.lock_trust() {
                trust.mark_introductions_declined(peer_key);
            }
            return Err(error);
        }
        let mut trust = self.lock_trust()?;
        let records = trust.records_for_without_prompt(peer_key, &self.identity, now_secs())?;
        Ok(records
            .iter()
            .map(oyna_core::SignedRecord::encode)
            .collect())
    }

    /// Asks the person to unlock, without holding the trust lock while they
    /// answer. Every caller that used to write `lock_trust()?.authenticate(..)`
    /// blocked every other session's handshake for the length of the prompt.
    fn unlock(&self, reason: &str) -> Result<(), DeviceError> {
        let keystore = self.lock_trust()?.keystore();
        keystore
            .authenticate(reason)
            .map_err(|error| DeviceError::Trust(error.into()))
    }

    /// Applies one record received from a session. Receiving never asks for an
    /// unlock; the signature and the signer's trust are checked by the store.
    pub fn apply_record(&self, bytes: &[u8]) -> Result<Option<DeviceEvent>, DeviceError> {
        let record = oyna_core::SignedRecord::decode(bytes)?;
        Ok(self.lock_trust()?.apply_record(&record, now_secs())?)
    }

    /// Stores a trusted host's wake details from a `wake` capability (plan 17).
    ///
    /// Returns `false` when the host is not in this device's trust store: a
    /// one-off or unauthenticated host leaves nothing behind. No unlock is
    /// asked for, because this does not change who is trusted — the same rule
    /// as receiving a signed record.
    pub fn store_wake(
        &self,
        peer_key: &[u8; 32],
        wake: oyna_core::WakeDetails,
    ) -> Result<bool, DeviceError> {
        Ok(self.lock_trust()?.set_wake(peer_key, wake)?)
    }

    /// Stores a trusted host's advertising key from an `ADV_KEY` packet
    /// (plan 14 PR2).
    ///
    /// Returns `false` when the peer is not in this device's trust store: a
    /// one-off or unauthenticated peer leaves nothing behind. No unlock is
    /// asked for, because receiving trusted metadata is not a change to who is
    /// trusted.
    pub fn store_advertising_key(
        &self,
        peer_key: &[u8; 32],
        key: [u8; oyna_core::ADVERTISING_KEY_LEN],
    ) -> Result<bool, DeviceError> {
        Ok(self.lock_trust()?.set_advertising_key(peer_key, key)?)
    }

    /// The advertising key stored for a trusted device, if it has sent one.
    #[must_use]
    pub fn advertising_key_for(
        &self,
        peer_key: &[u8; 32],
    ) -> Option<[u8; oyna_core::ADVERTISING_KEY_LEN]> {
        self.trust
            .lock()
            .ok()
            .and_then(|trust| trust.advertising_key_for(peer_key))
    }

    /// The trusted device behind a scanned `rid` (plan 14 PR2), accepting
    /// today's and yesterday's value.
    #[must_use]
    pub fn device_for_rid(
        &self,
        rid: &[u8],
        now: std::time::SystemTime,
    ) -> Option<oyna_core::TrustedDevice> {
        self.trust
            .lock()
            .ok()
            .and_then(|trust| trust.device_for_rid(rid, now).cloned())
    }

    /// Headless host: asks the owner's devices to let an unknown device in.
    pub fn request_approval(
        &self,
        requester_key: [u8; 32],
        requester_name: &str,
        requester_platform: Platform,
    ) -> Result<Vec<u8>, DeviceError> {
        let request = self.lock_trust()?.request_approval(
            requester_key,
            requester_name,
            requester_platform,
            now_secs(),
        )?;
        Ok(request.encode())
    }

    /// Approving device: signs a request about a host this device trusts. Asks
    /// the person to unlock first.
    pub fn approve_request(
        &self,
        request: &[u8],
        permissions: oyna_core::Permissions,
    ) -> Result<Vec<u8>, DeviceError> {
        let request = oyna_core::ApprovalRequest::decode(request)?;
        let approval =
            self.lock_trust()?
                .approve(&request, permissions, &self.identity, now_secs())?;
        Ok(approval.encode())
    }

    /// Headless host: accepts an approval signed by a trusted device.
    pub fn apply_approval(&self, bytes: &[u8]) -> Result<DeviceEvent, DeviceError> {
        let approval = oyna_core::Approval::decode(bytes)?;
        Ok(self.lock_trust()?.apply_approval(&approval, now_secs())?)
    }
}

/// What the person is asked to compare.
#[derive(Debug, Clone)]
pub struct PairingRequest {
    pub peer_name: String,
    /// Six digits, the same on both screens.
    pub digits: String,
    /// Seed of the emblem, drawn with `oyna_core::Emblem::from_seed`.
    pub emblem_seed: [u8; EMBLEM_SEED_LEN],
}

/// What the person chose after comparing the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingAnswer {
    /// The codes match: accept with the chosen tier (`Once`, `Saved`, or `Mine`).
    Accept(PairingTier),
    /// They do not match, or the person cancelled.
    Reject,
    /// Show this device's code and wait for the other person to type it there.
    ShowOnly,
    /// The other device shows the code; this person typed it here.
    EnterCode(String),
}

/// Shows the code and emblem and returns the person's choice.
pub trait PairingPrompt: Send + Sync {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>>;
}

/// After the first three messages: ask the person, exchange the confirmations
/// and return the paired device and the resolved pairing tier.
pub(crate) async fn confirm_and_finish<S>(
    stream: &mut S,
    session: &mut PairingSession,
    runtime: &DeviceRuntime,
    prompt: &dyn PairingPrompt,
) -> Result<(PairedPeer, PairingTier), DeviceError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let identity = runtime.identity();
    let (digits, emblem_seed) = session
        .confirmation()
        .map(|c| (c.digits.clone(), c.emblem_seed))
        .ok_or(DeviceError::Protocol("no confirmation yet"))?;
    let peer_name = session
        .peer_name()
        .ok_or(DeviceError::Protocol("peer unknown"))?
        .to_owned();

    tracing::debug!("pairing comparison ready; waiting for the person");
    let answer = prompt
        .confirm(PairingRequest {
            peer_name,
            digits,
            emblem_seed,
        })
        .await;
    let answered = match &answer {
        PairingAnswer::Accept(PairingTier::Once) => "accept once",
        PairingAnswer::Accept(PairingTier::Saved) => "accept saved",
        PairingAnswer::Accept(PairingTier::Mine) => "accept mine",
        PairingAnswer::Reject => "reject",
        PairingAnswer::ShowOnly => "show",
        PairingAnswer::EnterCode(_) => "code",
    };
    tracing::debug!(answered, "pairing comparison answered");
    match answer {
        PairingAnswer::Reject => {
            let reject = session.reject();
            frame::write(stream, &reject.encode()).await?;
            return Err(DeviceError::Declined);
        }
        PairingAnswer::Accept(tier) => {
            let confirm = session.accept(identity, tier)?;
            frame::write(stream, &confirm.encode()).await?;
            tracing::debug!("pairing confirmation sent");
            let reply = Message::decode(&frame::read(stream).await?)?;
            tracing::debug!("pairing confirmation reply received");
            session.handle(identity, reply)?;
        }
        PairingAnswer::EnterCode(code) => {
            let confirm = match session.enter_code(identity, &code) {
                Ok(message) => message,
                Err(error) => {
                    let reject = session.reject();
                    frame::write(stream, &reject.encode()).await?;
                    return Err(DeviceError::Pairing(error));
                }
            };
            frame::write(stream, &confirm.encode()).await?;
            let reply = Message::decode(&frame::read(stream).await?)?;
            session.handle(identity, reply)?;
        }
        PairingAnswer::ShowOnly => {
            if let Some(confirm) = session.show_only(identity)? {
                frame::write(stream, &confirm.encode()).await?;
            }
            // The other person types the code; their confirm arrives here, and
            // `handle` accepts locally and returns ours if it is still needed.
            while session.paired_peer().is_none() {
                let reply = Message::decode(&frame::read(stream).await?)?;
                if let Some(out) = session.handle(identity, reply)? {
                    frame::write(stream, &out.encode()).await?;
                }
            }
        }
    }
    let peer = session
        .paired_peer()
        .ok_or(DeviceError::Protocol("the peer did not confirm"))?;
    let tier = session.tier().unwrap_or(PairingTier::Once);
    Ok((peer, tier))
}

/// Keeps a finished pairing according to the resolved tier: in memory only for
/// `Once`, or stored after an OS unlock for `Saved` and `Mine`.
pub(crate) fn keep_paired(
    runtime: &DeviceRuntime,
    peer: &PairedPeer,
    tier: PairingTier,
    once_window: std::time::Duration,
) -> Result<(), DeviceError> {
    match tier {
        PairingTier::Once => {
            tracing::info!(peer = %peer.device_id, "paired just this once; not storing the device");
            runtime.add_once_peer(peer, once_window)?;
        }
        PairingTier::Saved => {
            runtime.add_peer(peer, peer.platform, DeviceKind::Saved, "Save this device")?;
        }
        PairingTier::Mine => {
            runtime.add_peer(
                peer,
                peer.platform,
                DeviceKind::Personal,
                "Add to My Devices",
            )?;
        }
    }
    Ok(())
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn initial_name_counter(data_dir: &Path) -> u64 {
    if !has_chosen_name(data_dir) {
        return 0;
    }
    std::fs::metadata(data_dir.join(DEVICE_NAME_FILE))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(1, |d| {
            u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
        })
}
