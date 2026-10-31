//! Shared OrchardPane core: who a device is, whether it is trusted, and what
//! it may do.
//!
//! Phase 0 builds this up in layers. This first layer is the device identity
//! and the [`KeyStore`] the native apps implement; pairing, the trust store and
//! sessions follow. See `docs/design/phase-0-core-and-trust.md`.

mod error;
mod identity;
mod keystore;

pub mod testing;

pub use error::Error;
pub use identity::{verify, DeviceId, Identity, DEVICE_ID_LEN, PUBLIC_KEY_LEN, SIGNATURE_LEN};
pub use keystore::{KeyStore, KeyStoreError};
