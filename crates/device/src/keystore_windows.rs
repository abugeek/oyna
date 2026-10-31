//! The Windows key store: DPAPI, scoped to the signed-in user.
//!
//! DPAPI seals the identity key under a key derived from the user's logon
//! credentials, so another user, or the same disk on another machine, cannot
//! open it. It is not hardware-backed; a TPM-backed CNG key is the next step.
//! There is also no unlock prompt yet: [`KeyStore::authenticate`] succeeds, so
//! on Windows adding a device is protected by being signed in and by the
//! comparison on both screens, not by Windows Hello.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use orchardpane_core::{KeyStore, KeyStoreError};
use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

/// Distinguishes this application's blobs from other DPAPI users on the account.
const ENTROPY: &[u8] = b"orchardpane-device-keystore-v1";

/// DPAPI-backed [`KeyStore`] for the current Windows user.
#[derive(Debug, Clone, Copy, Default)]
pub struct DpapiKeyStore;

fn blob(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB, KeyStoreError> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len())
            .map_err(|_| KeyStoreError::Unavailable("data too large for DPAPI".into()))?,
        pbData: bytes.as_ptr().cast_mut(),
    })
}

/// Copies and frees the buffer DPAPI allocated.
fn take(out: &CRYPT_INTEGER_BLOB) -> Vec<u8> {
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    unsafe { LocalFree(out.pbData as HLOCAL) };
    bytes
}

impl KeyStore for DpapiKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        let input = blob(plaintext)?;
        let entropy = blob(ENTROPY)?;
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &raw const input,
                std::ptr::null(),
                &raw const entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut output,
            )
        };
        if ok == 0 {
            return Err(KeyStoreError::Unavailable(format!(
                "CryptProtectData failed: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(take(&output))
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        let input = blob(sealed)?;
        let entropy = blob(ENTROPY)?;
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &raw const input,
                std::ptr::null_mut(),
                &raw const entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &raw mut output,
            )
        };
        if ok == 0 {
            // Wrong user, another machine, or a damaged file: all "not ours".
            tracing::warn!(
                error = %std::io::Error::last_os_error(),
                "CryptUnprotectData refused the sealed data"
            );
            return Err(KeyStoreError::Rejected);
        }
        Ok(take(&output))
    }

    fn authenticate(&self, reason: &str) -> Result<(), KeyStoreError> {
        use windows::core::HSTRING;
        use windows::Security::Credentials::UI::{
            UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
        };

        let availability = UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|operation| operation.join())
            .map_err(|error| KeyStoreError::Unavailable(error.to_string()))?;
        if availability != UserConsentVerifierAvailability::Available {
            tracing::warn!(
                ?availability,
                "Windows Hello is not available; adding a device without a prompt"
            );
            return Ok(());
        }
        let result = UserConsentVerifier::RequestVerificationAsync(&HSTRING::from(reason))
            .and_then(|operation| operation.join())
            .map_err(|error| KeyStoreError::Unavailable(error.to_string()))?;
        match result {
            UserConsentVerificationResult::Verified => Ok(()),
            UserConsentVerificationResult::Canceled => Err(KeyStoreError::Denied),
            other => {
                tracing::warn!(?other, "Windows Hello refused the unlock");
                Err(KeyStoreError::Denied)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trips_and_rejects_tampering() {
        let store = DpapiKeyStore;
        let sealed = store.seal(b"identity key bytes").unwrap();
        assert!(!sealed.windows(8).any(|w| w == b"identity"));
        assert_eq!(store.unseal(&sealed).unwrap(), b"identity key bytes");

        let mut tampered = sealed;
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert!(matches!(
            store.unseal(&tampered),
            Err(KeyStoreError::Rejected)
        ));
    }
}
