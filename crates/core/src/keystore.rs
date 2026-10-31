//! The platform key storage the native app provides.

use std::fmt::Debug;

/// Why a [`KeyStore`] operation failed.
#[derive(Debug, thiserror::Error)]
pub enum KeyStoreError {
    /// The platform store is not available right now (locked, no TPM, ...).
    #[error("key store unavailable: {0}")]
    Unavailable(String),
    /// The sealed data was not produced by this store, or was altered.
    #[error("sealed data rejected")]
    Rejected,
    /// The person declined or cancelled an unlock prompt.
    #[error("denied by the user")]
    Denied,
}

/// A hardware-backed wrapping key.
///
/// Secure Enclave and TPM/CNG cannot hold Ed25519 keys, so the core generates
/// the identity key itself and asks the platform to **seal** it: encrypt it
/// under a key that never leaves the Keychain / Android Keystore / CNG / DPAPI.
/// The core stores only the sealed bytes, and holds the plain key in memory
/// only inside [`Identity`](crate::Identity).
///
/// Implementations must authenticate and encrypt: `unseal` returns
/// [`KeyStoreError::Rejected`] for anything `seal` did not produce.
pub trait KeyStore: Send + Sync + Debug {
    /// Encrypts `plaintext` under the platform wrapping key.
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError>;

    /// Decrypts bytes produced by [`seal`](Self::seal).
    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError>;

    /// Asks the person to unlock the device (system passcode, Touch ID / Face
    /// ID, Windows Hello, Android screen lock) before something that adds or
    /// removes trust. `reason` is shown in the prompt. Returns
    /// [`KeyStoreError::Denied`] if they decline.
    ///
    /// Headless hosts have no one to ask; their implementation returns `Ok`,
    /// and the core never calls this for approvals a host receives.
    fn authenticate(&self, reason: &str) -> Result<(), KeyStoreError>;
}
