//! Chosen device name storage, signed name updates, and tier-upgrade
//! payloads. See `docs/tasks/28-onboarding-and-device-names/IMPLEMENTATION_PLAN.md` §3
//! and `docs/tasks/27-device-tiers-once-saved-my-devices/IMPLEMENTATION_PLAN.md` §4.

use std::fs;
use std::path::Path;

use crate::error::Error;
use crate::identity::{Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify, write_atomically};
use crate::pairing::validate_name;
use crate::trust::{Reader, TrustError};

/// File inside `data_dir` holding the person's chosen device name.
pub const DEVICE_NAME_FILE: &str = "device-name";

const NAME_UPDATE_LABEL: &[u8] = b"oyna-name-update-v1";
const TIER_UPGRADE_LABEL: &[u8] = b"oyna-tier-upgrade-v1";

/// Loads the stored device name from `<data_dir>/device-name`, if present and valid.
#[must_use]
pub fn load_device_name(data_dir: &Path) -> Option<String> {
    let path = data_dir.join(DEVICE_NAME_FILE);
    let text = fs::read_to_string(path).ok()?;
    validate_name(&text).ok()?;
    Some(text)
}

/// Validates and atomically stores `name` in `<data_dir>/device-name`.
pub fn save_device_name(data_dir: &Path, name: &str) -> Result<(), Error> {
    validate_name(name).map_err(|_| Error::InvalidDeviceName)?;
    fs::create_dir_all(data_dir)?;
    write_atomically(&data_dir.join(DEVICE_NAME_FILE), name.as_bytes())?;
    Ok(())
}

/// Whether the person has already chosen and saved a device name.
#[must_use]
pub fn has_chosen_name(data_dir: &Path) -> bool {
    load_device_name(data_dir).is_some()
}

/// Signed device rename notification sent to Saved and My Devices peers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameUpdate {
    pub name: String,
    pub counter: u64,
    pub signature: [u8; SIGNATURE_LEN],
}

impl NameUpdate {
    /// Signs a device name update with `identity`.
    pub fn sign(identity: &Identity, name: &str, counter: u64) -> Result<Self, Error> {
        validate_name(name).map_err(|_| Error::InvalidDeviceName)?;
        let mut update = Self {
            name: name.to_owned(),
            counter,
            signature: [0; SIGNATURE_LEN],
        };
        update.signature = identity.sign(&update.signed_bytes());
        Ok(update)
    }

    /// Checks that `self.name` is valid and `self.signature` verifies under `public_key`.
    #[must_use]
    pub fn verify(&self, public_key: &[u8; PUBLIC_KEY_LEN]) -> bool {
        validate_name(&self.name).is_ok()
            && verify(public_key, &self.signed_bytes(), &self.signature)
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(9 + self.name.len());
        out.extend_from_slice(&self.counter.to_be_bytes());
        out.push(u8::try_from(self.name.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(self.name.as_bytes());
        out
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(NAME_UPDATE_LABEL.len() + 9 + self.name.len());
        out.extend_from_slice(NAME_UPDATE_LABEL);
        out.extend_from_slice(&self.payload());
        out
    }

    /// Serialises the name update for wire transport.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.payload();
        out.extend_from_slice(&self.signature);
        out
    }

    /// Parses a name update strictly.
    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let counter = u64::from_be_bytes(reader.array()?);
        let len = usize::from(reader.byte()?);
        let name = std::str::from_utf8(reader.take(len)?)
            .map_err(|_| TrustError::Malformed("device name"))?
            .to_owned();
        validate_name(&name).map_err(|_| TrustError::Malformed("device name"))?;
        let signature = reader.array()?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self {
            name,
            counter,
            signature,
        })
    }
}

/// Request from a Saved peer to promote the relationship to My Devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierUpgradeRequest {
    pub nonce: [u8; 16],
}

impl TierUpgradeRequest {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.nonce.to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let nonce = reader.array()?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self { nonce })
    }
}

/// Signed acceptance of a Saved -> My Devices promotion request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TierUpgradeAccept {
    pub nonce: [u8; 16],
    pub signature: [u8; SIGNATURE_LEN],
}

impl TierUpgradeAccept {
    /// Signs acceptance over `(nonce, requester_key, accepter_key)`.
    #[must_use]
    pub fn sign(
        identity: &Identity,
        requester_key: &[u8; PUBLIC_KEY_LEN],
        nonce: [u8; 16],
    ) -> Self {
        let mut accepter_key = [0u8; PUBLIC_KEY_LEN];
        accepter_key.copy_from_slice(identity.public_key());
        let signed = Self::signed_bytes(&nonce, requester_key, &accepter_key);
        Self {
            nonce,
            signature: identity.sign(&signed),
        }
    }

    /// Verifies the acceptance signature against `accepter_key` and `requester_key`.
    #[must_use]
    pub fn verify(
        &self,
        accepter_key: &[u8; PUBLIC_KEY_LEN],
        requester_key: &[u8; PUBLIC_KEY_LEN],
    ) -> bool {
        let signed = Self::signed_bytes(&self.nonce, requester_key, accepter_key);
        verify(accepter_key, &signed, &self.signature)
    }

    fn signed_bytes(
        nonce: &[u8; 16],
        requester_key: &[u8; PUBLIC_KEY_LEN],
        accepter_key: &[u8; PUBLIC_KEY_LEN],
    ) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(TIER_UPGRADE_LABEL.len() + 16 + PUBLIC_KEY_LEN + PUBLIC_KEY_LEN);
        out.extend_from_slice(TIER_UPGRADE_LABEL);
        out.extend_from_slice(nonce);
        out.extend_from_slice(requester_key);
        out.extend_from_slice(accepter_key);
        out
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + SIGNATURE_LEN);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let nonce = reader.array()?;
        let signature = reader.array()?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self { nonce, signature })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::testing::MemoryKeyStore;

    fn key_of(identity: &Identity) -> [u8; PUBLIC_KEY_LEN] {
        let mut out = [0u8; PUBLIC_KEY_LEN];
        out.copy_from_slice(identity.public_key());
        out
    }

    #[test]
    fn device_name_load_save_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_chosen_name(dir.path()));
        assert_eq!(load_device_name(dir.path()), None);

        for invalid in ["", "bad\nname", "bad\0name", &"x".repeat(65)] {
            assert!(matches!(
                save_device_name(dir.path(), invalid),
                Err(Error::InvalidDeviceName)
            ));
            assert!(!has_chosen_name(dir.path()));
        }

        save_device_name(dir.path(), "Ali's MacBook Air").unwrap();
        assert!(has_chosen_name(dir.path()));
        assert_eq!(
            load_device_name(dir.path()).as_deref(),
            Some("Ali's MacBook Air")
        );

        save_device_name(dir.path(), "Studio PC").unwrap();
        assert_eq!(load_device_name(dir.path()).as_deref(), Some("Studio PC"));
    }

    #[test]
    fn name_update_signs_verifies_and_round_trips() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(&MemoryKeyStore::new(), dir_a.path()).unwrap();
        let b = Identity::load_or_create(&MemoryKeyStore::new(), dir_b.path()).unwrap();

        assert!(matches!(
            NameUpdate::sign(&a, "", 1),
            Err(Error::InvalidDeviceName)
        ));

        let update = NameUpdate::sign(&a, "Ali's Laptop", 3).unwrap();
        let encoded = update.encode();
        let decoded = NameUpdate::decode(&encoded).unwrap();
        assert_eq!(decoded, update);
        assert!(decoded.verify(&key_of(&a)));
        assert!(!decoded.verify(&key_of(&b)));

        let mut tampered = decoded.clone();
        tampered.counter = 4;
        assert!(!tampered.verify(&key_of(&a)));

        assert!(NameUpdate::decode(&encoded[..encoded.len() - 1]).is_err());
        let mut extra = encoded;
        extra.push(0);
        assert!(NameUpdate::decode(&extra).is_err());
    }

    #[test]
    fn tier_upgrade_messages_sign_verify_and_round_trip() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let a = Identity::load_or_create(&MemoryKeyStore::new(), dir_a.path()).unwrap();
        let b = Identity::load_or_create(&MemoryKeyStore::new(), dir_b.path()).unwrap();
        let key_a = key_of(&a);
        let key_b = key_of(&b);

        let req = TierUpgradeRequest { nonce: [0x42; 16] };
        let req_bytes = req.encode();
        assert_eq!(TierUpgradeRequest::decode(&req_bytes).unwrap(), req);
        assert!(TierUpgradeRequest::decode(&req_bytes[..15]).is_err());
        let mut req_extra = req_bytes;
        req_extra.push(1);
        assert!(TierUpgradeRequest::decode(&req_extra).is_err());

        let accept = TierUpgradeAccept::sign(&b, &key_a, req.nonce);
        let accept_bytes = accept.encode();
        let decoded = TierUpgradeAccept::decode(&accept_bytes).unwrap();
        assert_eq!(decoded, accept);
        assert!(decoded.verify(&key_b, &key_a));
        // Wrong accepter or wrong requester fails verification.
        assert!(!decoded.verify(&key_a, &key_a));
        assert!(!decoded.verify(&key_b, &key_b));
        assert!(TierUpgradeAccept::decode(&accept_bytes[..accept_bytes.len() - 1]).is_err());
    }
}
