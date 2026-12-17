//! Helpers for tests, here and in the native bindings. Not for production:
//! the wrapping key lives in ordinary memory.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};

use crate::keystore::{KeyStore, KeyStoreError};

/// A [`KeyStore`] whose AES-256-GCM wrapping key is held in memory.
pub struct MemoryKeyStore {
    key: LessSafeKey,
    deny_unlock: AtomicBool,
    unlocks: AtomicUsize,
    last_reason: Mutex<Option<String>>,
}

impl std::fmt::Debug for MemoryKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryKeyStore").finish_non_exhaustive()
    }
}

impl MemoryKeyStore {
    /// Creates a store with a fresh random wrapping key.
    ///
    /// # Panics
    /// If the operating system random source fails.
    #[must_use]
    #[allow(clippy::expect_used)]
    pub fn new() -> Self {
        let mut bytes = [0u8; 32];
        SystemRandom::new()
            .fill(&mut bytes)
            .expect("system random source");
        let unbound = UnboundKey::new(&AES_256_GCM, &bytes).expect("32-byte AES-256 key");
        Self {
            key: LessSafeKey::new(unbound),
            deny_unlock: AtomicBool::new(false),
            unlocks: AtomicUsize::new(0),
            last_reason: Mutex::new(None),
        }
    }

    /// Makes [`KeyStore::authenticate`] fail, as if the person cancelled.
    pub fn set_unlock_denied(&self, denied: bool) {
        self.deny_unlock.store(denied, Ordering::SeqCst);
    }

    /// How many times a person was asked to unlock. A test uses this to prove a
    /// reconnect does not produce a second prompt.
    #[must_use]
    pub fn unlock_count(&self) -> usize {
        self.unlocks.load(Ordering::SeqCst)
    }

    /// What the last unlock prompt told the person, so a test can check
    /// that a prompt names what it is about.
    #[must_use]
    pub fn last_unlock_reason(&self) -> Option<String> {
        self.last_reason.lock().map_or_else(
            |poisoned| poisoned.into_inner().clone(),
            |guard| guard.clone(),
        )
    }
}

impl Default for MemoryKeyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl KeyStore for MemoryKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        let mut nonce_bytes = [0u8; NONCE_LEN];
        SystemRandom::new()
            .fill(&mut nonce_bytes)
            .map_err(|_| KeyStoreError::Unavailable("random source".into()))?;
        let mut out = nonce_bytes.to_vec();
        let mut buffer = plaintext.to_vec();
        self.key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::empty(),
                &mut buffer,
            )
            .map_err(|_| KeyStoreError::Unavailable("seal failed".into()))?;
        out.extend_from_slice(&buffer);
        Ok(out)
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        if sealed.len() < NONCE_LEN {
            return Err(KeyStoreError::Rejected);
        }
        let (nonce_bytes, body) = sealed.split_at(NONCE_LEN);
        let nonce =
            Nonce::try_assume_unique_for_key(nonce_bytes).map_err(|_| KeyStoreError::Rejected)?;
        let mut buffer = body.to_vec();
        let plain = self
            .key
            .open_in_place(nonce, Aad::empty(), &mut buffer)
            .map_err(|_| KeyStoreError::Rejected)?;
        Ok(plain.to_vec())
    }

    fn authenticate(&self, reason: &str) -> Result<(), KeyStoreError> {
        self.unlocks.fetch_add(1, Ordering::SeqCst);
        match self.last_reason.lock() {
            Ok(mut guard) => *guard = Some(reason.to_owned()),
            Err(poisoned) => *poisoned.into_inner() = Some(reason.to_owned()),
        }
        if self.deny_unlock.load(Ordering::SeqCst) {
            Err(KeyStoreError::Denied)
        } else {
            Ok(())
        }
    }
}
