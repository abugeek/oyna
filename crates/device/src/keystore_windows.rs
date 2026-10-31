//! The Windows key store: a TPM/CNG AES-GCM key, with DPAPI as the fallback.
//!
//! On a machine with a usable TPM, a persisted CNG key wraps a random AES-256
//! key that seals the identity, so the raw identity key only exists in memory
//! while the app runs. Blobs carry a TPM marker; a legacy DPAPI blob still
//! unseals through the fallback when no TPM is available.
//!
//! [`KeyStore::authenticate`] asks for Windows Hello when the device supports
//! it, so adding or removing a device requires the person's approval. When
//! Hello is unavailable it logs that fact and continues, because a desktop
//! without a PIN or biometrics would otherwise be unable to pair at all.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use oyna_core::{KeyStore, KeyStoreError};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    NCRYPT_ALLOW_ALL_USAGES, NCRYPT_HANDLE, NCRYPT_KEY_HANDLE, NCRYPT_KEY_USAGE_PROPERTY,
    NCRYPT_LENGTH_PROPERTY, NCRYPT_PAD_PKCS1_FLAG, NCRYPT_PROV_HANDLE, NCRYPT_RSA_ALGORITHM,
    NCryptCreatePersistedKey, NCryptDecrypt, NCryptEncrypt, NCryptFinalizeKey, NCryptFreeObject,
    NCryptOpenKey, NCryptOpenStorageProvider, NCryptSetProperty,
};

/// Distinguishes this application's blobs from other DPAPI users on the account.
const ENTROPY: &[u8] = b"oyna-device-keystore-v1";
/// Hybrid blobs start with this marker; old blobs are plain DPAPI.
const TPM_MAGIC: &[u8; 4] = b"OPT1";
const TPM_KEY_NAME: &str = "oyna-device-wrap-v1";
const TPM_PROVIDER: &str = "Microsoft Platform Crypto Provider";

/// DPAPI-backed [`KeyStore`] for the current Windows user.
#[derive(Debug, Clone, Copy, Default)]
pub struct DpapiKeyStore;

impl DpapiKeyStore {
    /// Rig diagnostic: attempt only the TPM/CNG wrapper path.
    pub fn seal_with_tpm(&self, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        tpm_seal(plaintext).map_err(|error| error.to_string())
    }
}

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

fn dpapi_seal(plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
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

fn dpapi_unseal(sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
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
        tracing::warn!(
            error = %std::io::Error::last_os_error(),
            "CryptUnprotectData refused the sealed data"
        );
        return Err(KeyStoreError::Rejected);
    }
    Ok(take(&output))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn ncrypt_ok(status: i32, what: &str) -> Result<(), KeyStoreError> {
    if status >= 0 {
        Ok(())
    } else {
        Err(KeyStoreError::Unavailable(format!(
            "{what} failed: {status:#x}"
        )))
    }
}

fn tpm_key() -> Result<(NCRYPT_PROV_HANDLE, NCRYPT_KEY_HANDLE), KeyStoreError> {
    let mut provider: NCRYPT_PROV_HANDLE = 0;
    let provider_name = wide(TPM_PROVIDER);
    ncrypt_ok(
        unsafe { NCryptOpenStorageProvider(&raw mut provider, provider_name.as_ptr(), 0) },
        "NCryptOpenStorageProvider",
    )?;
    let mut key: NCRYPT_KEY_HANDLE = 0;
    let key_name = wide(TPM_KEY_NAME);
    let open = unsafe { NCryptOpenKey(provider, &raw mut key, key_name.as_ptr(), 0, 0) };
    if open >= 0 {
        return Ok((provider, key));
    }
    let algorithm = NCRYPT_RSA_ALGORITHM;
    let created = unsafe {
        NCryptCreatePersistedKey(provider, &raw mut key, algorithm, key_name.as_ptr(), 0, 0)
    };
    if let Err(error) = ncrypt_ok(created, "NCryptCreatePersistedKey") {
        unsafe { NCryptFreeObject(provider as NCRYPT_HANDLE) };
        return Err(error);
    }
    let usage = NCRYPT_ALLOW_ALL_USAGES.to_ne_bytes();
    ncrypt_ok(
        unsafe {
            NCryptSetProperty(
                key,
                NCRYPT_KEY_USAGE_PROPERTY,
                usage.as_ptr(),
                usage.len() as u32,
                0,
            )
        },
        "NCryptSetProperty(usage)",
    )?;
    let bits = 2048u32.to_ne_bytes();
    ncrypt_ok(
        unsafe {
            NCryptSetProperty(
                key,
                NCRYPT_LENGTH_PROPERTY,
                bits.as_ptr(),
                bits.len() as u32,
                0,
            )
        },
        "NCryptSetProperty(length)",
    )?;
    if let Err(error) = ncrypt_ok(unsafe { NCryptFinalizeKey(key, 0) }, "NCryptFinalizeKey") {
        unsafe {
            NCryptFreeObject(key as NCRYPT_HANDLE);
            NCryptFreeObject(provider as NCRYPT_HANDLE);
        }
        return Err(error);
    }
    Ok((provider, key))
}

fn tpm_encrypt(plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
    let (provider, key) = tpm_key()?;
    let mut output = vec![0u8; 512];
    let mut written = 0u32;
    let status = unsafe {
        NCryptEncrypt(
            key,
            plaintext.as_ptr(),
            u32::try_from(plaintext.len())
                .map_err(|_| KeyStoreError::Unavailable("input too large".into()))?,
            std::ptr::null(),
            output.as_mut_ptr(),
            output.len() as u32,
            &raw mut written,
            NCRYPT_PAD_PKCS1_FLAG,
        )
    };
    unsafe {
        NCryptFreeObject(key as NCRYPT_HANDLE);
        NCryptFreeObject(provider as NCRYPT_HANDLE);
    }
    ncrypt_ok(status, "NCryptEncrypt")?;
    output.truncate(written as usize);
    Ok(output)
}

fn tpm_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
    let (provider, key) = tpm_key()?;
    let mut output = vec![0u8; 64];
    let mut written = 0u32;
    let status = unsafe {
        NCryptDecrypt(
            key,
            ciphertext.as_ptr(),
            u32::try_from(ciphertext.len())
                .map_err(|_| KeyStoreError::Unavailable("input too large".into()))?,
            std::ptr::null(),
            output.as_mut_ptr(),
            output.len() as u32,
            &raw mut written,
            NCRYPT_PAD_PKCS1_FLAG,
        )
    };
    unsafe {
        NCryptFreeObject(key as NCRYPT_HANDLE);
        NCryptFreeObject(provider as NCRYPT_HANDLE);
    }
    ncrypt_ok(status, "NCryptDecrypt")?;
    output.truncate(written as usize);
    Ok(output)
}

fn tpm_seal(plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
    let random = SystemRandom::new();
    let mut key_bytes = [0u8; 32];
    random
        .fill(&mut key_bytes)
        .map_err(|_| KeyStoreError::Unavailable("random key failed".into()))?;
    let wrapped = tpm_encrypt(&key_bytes)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes)
        .map_err(|_| KeyStoreError::Unavailable("AES key rejected".into()))?;
    let key = LessSafeKey::new(unbound);
    let mut nonce_bytes = [0u8; 12];
    random
        .fill(&mut nonce_bytes)
        .map_err(|_| KeyStoreError::Unavailable("random nonce failed".into()))?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut ciphertext = plaintext.to_vec();
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut ciphertext)
        .map_err(|_| KeyStoreError::Unavailable("AES seal failed".into()))?;
    let mut out = Vec::with_capacity(4 + 4 + wrapped.len() + 12 + ciphertext.len());
    out.extend_from_slice(TPM_MAGIC);
    out.extend_from_slice(&(wrapped.len() as u32).to_be_bytes());
    out.extend_from_slice(&wrapped);
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

fn tpm_unseal(sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
    if sealed.len() < 20 || !sealed.starts_with(TPM_MAGIC) {
        return Err(KeyStoreError::Rejected);
    }
    let wrap_len = u32::from_be_bytes([sealed[4], sealed[5], sealed[6], sealed[7]]) as usize;
    let wrap_end = 8usize
        .checked_add(wrap_len)
        .filter(|end| end + 12 <= sealed.len())
        .ok_or(KeyStoreError::Rejected)?;
    let key_bytes = tpm_decrypt(&sealed[8..wrap_end])?;
    let nonce_bytes: [u8; 12] = sealed[wrap_end..wrap_end + 12]
        .try_into()
        .map_err(|_| KeyStoreError::Rejected)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes).map_err(|_| KeyStoreError::Rejected)?;
    let key = LessSafeKey::new(unbound);
    let mut plaintext = sealed[wrap_end + 12..].to_vec();
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let opened = key
        .open_in_place(nonce, Aad::empty(), &mut plaintext)
        .map_err(|_| KeyStoreError::Rejected)?;
    Ok(opened.to_vec())
}

impl KeyStore for DpapiKeyStore {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        match tpm_seal(plaintext) {
            Ok(blob) => Ok(blob),
            Err(error) => {
                tracing::debug!(%error, "TPM wrapping unavailable; using DPAPI");
                dpapi_seal(plaintext)
            }
        }
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        if sealed.starts_with(TPM_MAGIC) {
            tpm_unseal(sealed)
        } else {
            dpapi_unseal(sealed)
        }
    }

    fn authenticate(&self, reason: &str) -> Result<(), KeyStoreError> {
        use windows::Security::Credentials::UI::{
            UserConsentVerificationResult, UserConsentVerifier, UserConsentVerifierAvailability,
        };
        use windows::core::HSTRING;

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
