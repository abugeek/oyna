use crate::keystore::KeyStoreError;

/// Errors from the core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("key store: {0}")]
    KeyStore(#[from] KeyStoreError),
    #[error("identity file {0} exists but cannot be used; refusing to replace it")]
    IdentityUnusable(String),
    #[error("advertising key file {0} exists but cannot be used; refusing to replace it")]
    AdvertisingUnusable(String),
    #[error("certificate generation failed: {0}")]
    Certificate(#[from] rcgen::Error),
    #[error("key generation failed")]
    KeyGeneration,
    #[error("invalid device name")]
    InvalidDeviceName,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
