//! Device identity: one Ed25519 key per installation.

use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use rcgen::{CertificateParams, KeyPair, PKCS_ED25519, RemoteKeyPair, SignatureAlgorithm};
use ring::digest::{SHA256, digest};
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};

use crate::advertising::AdvertisingKey;
use crate::error::Error;
use crate::keystore::KeyStore;

/// Length of an Ed25519 public key.
pub const PUBLIC_KEY_LEN: usize = 32;
/// Length of an Ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;
/// Length of a [`DeviceId`].
pub const DEVICE_ID_LEN: usize = 16;

const IDENTITY_FILE: &str = "identity.sealed";

/// First 16 bytes of the SHA-256 of a device's public key.
///
/// People never see this as hex; it only appears inside the emblem. `Display`
/// is for logs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId([u8; DEVICE_ID_LEN]);

impl DeviceId {
    /// Derives the id of a public key.
    #[must_use]
    pub fn from_public_key(public_key: &[u8]) -> Self {
        let hash = digest(&SHA256, public_key);
        let mut id = [0u8; DEVICE_ID_LEN];
        id.copy_from_slice(&hash.as_ref()[..DEVICE_ID_LEN]);
        Self(id)
    }

    #[must_use]
    pub fn from_bytes(bytes: [u8; DEVICE_ID_LEN]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub fn as_bytes(&self) -> &[u8; DEVICE_ID_LEN] {
        &self.0
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceId({self})")
    }
}

/// Lets rcgen sign the certificate with the identity key without the PKCS#8
/// bytes ever being handed to it.
struct IdentitySigner(Arc<Ed25519KeyPair>);

impl RemoteKeyPair for IdentitySigner {
    fn public_key(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }

    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        Ok(self.0.sign(msg).as_ref().to_vec())
    }

    fn algorithm(&self) -> &'static SignatureAlgorithm {
        &PKCS_ED25519
    }
}

/// This installation's identity: key pair, device id, TLS certificate and the
/// advertising key that lets its own devices recognise it on the network
/// (plan 14 section A).
pub struct Identity {
    key_pair: Arc<Ed25519KeyPair>,
    device_id: DeviceId,
    certificate_der: Vec<u8>,
    advertising: AdvertisingKey,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Identity")
            .field("device_id", &self.device_id)
            .finish_non_exhaustive()
    }
}

impl Identity {
    /// Loads the identity sealed in `data_dir`, creating it on first launch.
    ///
    /// An existing identity file that cannot be unsealed is an error, never a
    /// reason to generate a new key: that would silently drop this device out
    /// of every group it belongs to.
    pub fn load_or_create(store: &dyn KeyStore, data_dir: &Path) -> Result<Self, Error> {
        let path = data_dir.join(IDENTITY_FILE);
        if path.exists() {
            let sealed = fs::read(&path)?;
            let pkcs8 = store.unseal(&sealed).map_err(|error| {
                tracing::error!(%error, path = %path.display(), "cannot unseal device identity");
                Error::IdentityUnusable(path.display().to_string())
            })?;
            let key_pair = Ed25519KeyPair::from_pkcs8(&pkcs8)
                .map_err(|_| Error::IdentityUnusable(path.display().to_string()))?;
            // The advertising key lives beside the identity and follows the
            // same rule: created once, never silently regenerated.
            let advertising = AdvertisingKey::load_or_create(store, data_dir)?;
            return Self::from_key_pair(key_pair, advertising);
        }

        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|_| Error::KeyGeneration)?;
        let sealed = store.seal(pkcs8.as_ref())?;
        fs::create_dir_all(data_dir)?;
        write_atomically(&path, &sealed)?;
        let key_pair =
            Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| Error::KeyGeneration)?;
        let advertising = AdvertisingKey::load_or_create(store, data_dir)?;
        let identity = Self::from_key_pair(key_pair, advertising)?;
        tracing::info!(device_id = %identity.device_id, "created device identity");
        Ok(identity)
    }

    fn from_key_pair(key_pair: Ed25519KeyPair, advertising: AdvertisingKey) -> Result<Self, Error> {
        let key_pair = Arc::new(key_pair);
        let device_id = DeviceId::from_public_key(key_pair.public_key().as_ref());
        let signer = KeyPair::from_remote(Box::new(IdentitySigner(Arc::clone(&key_pair))))?;
        let params = CertificateParams::new(vec![format!("oyna-device-{device_id}")])?;
        let certificate_der = params.self_signed(&signer)?.der().to_vec();
        Ok(Self {
            key_pair,
            device_id,
            certificate_der,
            advertising,
        })
    }

    #[must_use]
    pub fn device_id(&self) -> DeviceId {
        self.device_id
    }

    /// The raw 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_key(&self) -> &[u8] {
        self.key_pair.public_key().as_ref()
    }

    /// Signs `message` with the identity key.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> [u8; SIGNATURE_LEN] {
        let mut out = [0u8; SIGNATURE_LEN];
        out.copy_from_slice(self.key_pair.sign(message).as_ref());
        out
    }

    /// DER of this device's TLS certificate, self-signed by the identity key.
    /// Stable for the life of the process; peers pin the public key, not this.
    #[must_use]
    pub fn certificate_der(&self) -> &[u8] {
        &self.certificate_der
    }

    /// The random key behind this device's rotating mDNS advertisement.
    ///
    /// Secret: only a mutually authenticated session may carry it (type 29
    /// `ADV_KEY`). The host advertises its daily rid, never this key.
    #[must_use]
    pub fn advertising_key(&self) -> &AdvertisingKey {
        &self.advertising
    }
}

/// Checks an Ed25519 signature made by `public_key`.
#[must_use]
pub fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(message, signature)
        .is_ok()
}

pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temp = path.with_extension("tmp");
    let mut file = fs::File::create(&temp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temp, path)?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::testing::MemoryKeyStore;

    fn fresh(dir: &Path) -> Identity {
        Identity::load_or_create(&MemoryKeyStore::new(), dir).unwrap()
    }

    #[test]
    fn identity_survives_reload_with_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        let first = Identity::load_or_create(&store, dir.path()).unwrap();
        let second = Identity::load_or_create(&store, dir.path()).unwrap();
        assert_eq!(first.device_id(), second.device_id());
        assert_eq!(first.public_key(), second.public_key());
    }

    #[test]
    fn the_advertising_key_is_created_with_the_identity_and_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        let first = Identity::load_or_create(&store, dir.path()).unwrap();
        let second = Identity::load_or_create(&store, dir.path()).unwrap();
        assert_eq!(
            first.advertising_key().as_bytes(),
            second.advertising_key().as_bytes()
        );
        assert!(
            dir.path()
                .join(crate::advertising::ADVERTISING_FILE)
                .exists()
        );
    }

    #[test]
    fn an_unusable_advertising_file_fails_the_identity_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        Identity::load_or_create(&store, dir.path()).unwrap();
        let path = dir.path().join(crate::advertising::ADVERTISING_FILE);
        let mut sealed = fs::read(&path).unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        fs::write(&path, &sealed).unwrap();
        assert!(matches!(
            Identity::load_or_create(&store, dir.path()),
            Err(Error::AdvertisingUnusable(_))
        ));
    }

    #[test]
    fn two_installations_get_different_ids() {
        let a = fresh(tempfile::tempdir().unwrap().path());
        let b = fresh(tempfile::tempdir().unwrap().path());
        assert_ne!(a.device_id(), b.device_id());
    }

    #[test]
    fn device_id_is_truncated_sha256_of_the_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let identity = fresh(dir.path());
        let hash = digest(&SHA256, identity.public_key());
        assert_eq!(
            identity.device_id().as_bytes(),
            &hash.as_ref()[..DEVICE_ID_LEN]
        );
        assert_eq!(identity.public_key().len(), PUBLIC_KEY_LEN);
    }

    /// The Apple apps compute the same id in Swift (`DeviceID.of`) to name a
    /// device in Handoff; `DeviceHandoffTests` checks this same vector.
    #[test]
    fn device_id_text_form_is_stable() {
        let key: Vec<u8> = (0u8..32).collect();
        assert_eq!(
            DeviceId::from_public_key(&key).to_string(),
            "630dcd2966c4336691125448bbb25b4f"
        );
    }

    #[test]
    fn sealed_file_does_not_contain_the_plain_key() {
        let dir = tempfile::tempdir().unwrap();
        let identity = fresh(dir.path());
        let sealed = fs::read(dir.path().join(IDENTITY_FILE)).unwrap();
        assert!(
            !sealed
                .windows(PUBLIC_KEY_LEN)
                .any(|w| w == identity.public_key())
        );
    }

    #[test]
    fn unusable_identity_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        fresh(dir.path());
        let before = fs::read(dir.path().join(IDENTITY_FILE)).unwrap();
        // A different wrapping key, as after a keychain reset.
        let error = Identity::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap_err();
        assert!(matches!(error, Error::IdentityUnusable(_)));
        assert_eq!(before, fs::read(dir.path().join(IDENTITY_FILE)).unwrap());
    }

    #[test]
    fn tampered_identity_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryKeyStore::new();
        Identity::load_or_create(&store, dir.path()).unwrap();
        let path = dir.path().join(IDENTITY_FILE);
        let mut sealed = fs::read(&path).unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        fs::write(&path, sealed).unwrap();
        assert!(matches!(
            Identity::load_or_create(&store, dir.path()),
            Err(Error::IdentityUnusable(_))
        ));
    }

    #[test]
    fn signatures_verify_and_reject_changes() {
        let dir = tempfile::tempdir().unwrap();
        let identity = fresh(dir.path());
        let signature = identity.sign(b"hello");
        assert!(verify(identity.public_key(), b"hello", &signature));
        assert!(!verify(identity.public_key(), b"hellp", &signature));
        let mut bad = signature;
        bad[0] ^= 1;
        assert!(!verify(identity.public_key(), b"hello", &bad));
    }

    #[test]
    fn certificate_carries_the_identity_public_key() {
        let dir = tempfile::tempdir().unwrap();
        let identity = fresh(dir.path());
        assert!(
            identity
                .certificate_der()
                .windows(PUBLIC_KEY_LEN)
                .any(|w| w == identity.public_key())
        );
    }
}
