//! Upgrading a long-code pairing to device identities.
//!
//! A host and viewer paired with the old long code already trust each other
//! through the certificate pin and the client token. On the first connection
//! after an update they run this exchange inside that pinned channel: each side
//! sends its identity key, name and platform, signed over the pinned
//! certificate fingerprint and the TLS exporter value of this connection. Each
//! side verifies the other's signature, stores the key (see
//! [`TrustStore::add_paired`](crate::TrustStore::add_paired)) and the token is
//! forgotten. No code is shown, because the pin already authenticates the host
//! and the token the viewer.
//!
//! The signature proves each side holds the key it presents; it does not
//! authenticate anyone, which is why this is only ever run on a channel the
//! long code has already authenticated.

use ring::digest::{SHA256, digest};

use crate::DeviceId;
use crate::identity::{Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify};
use crate::pairing::{PairedPeer, validate_name};
use crate::trust::{Platform, TrustError};

const LABEL: &[u8] = b"oyna-upgrade-v1";
const VERSION: u8 = 1;

/// Which end of the pinned connection is speaking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeRole {
    /// The viewer, which connected with the long code.
    Viewer,
    /// The host, whose certificate the long code pins.
    Host,
}

impl UpgradeRole {
    fn byte(self) -> u8 {
        match self {
            Self::Viewer => 1,
            Self::Host => 2,
        }
    }

    fn peer(self) -> Self {
        match self {
            Self::Viewer => Self::Host,
            Self::Host => Self::Viewer,
        }
    }
}

/// What both sides know about the connection they upgrade on.
#[derive(Clone, Copy, Debug)]
pub struct UpgradeChannel {
    /// SHA-256 of the host's pinned certificate.
    pub pinned_fingerprint: [u8; 32],
    /// The TLS exporter value, from [`upgrade_channel_binding`](crate::upgrade_channel_binding).
    pub binding: [u8; 32],
}

/// One side's identity, signed for one connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeHello {
    pub public_key: [u8; PUBLIC_KEY_LEN],
    pub name: String,
    pub platform: Platform,
    pub signature: [u8; SIGNATURE_LEN],
}

impl UpgradeHello {
    fn signed_bytes(
        role: UpgradeRole,
        channel: &UpgradeChannel,
        public_key: &[u8; PUBLIC_KEY_LEN],
        name: &str,
        platform: Platform,
    ) -> Vec<u8> {
        let mut out = LABEL.to_vec();
        out.push(role.byte());
        out.extend_from_slice(&channel.pinned_fingerprint);
        out.extend_from_slice(&channel.binding);
        out.extend_from_slice(public_key);
        out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(name.as_bytes());
        out.push(platform.as_u8());
        out
    }

    /// Builds this device's hello for `role` on `channel`.
    pub fn new(
        identity: &Identity,
        name: &str,
        platform: Platform,
        role: UpgradeRole,
        channel: &UpgradeChannel,
    ) -> Result<Self, TrustError> {
        validate_name(name).map_err(|_| TrustError::Malformed("device name"))?;
        let mut public_key = [0u8; PUBLIC_KEY_LEN];
        public_key.copy_from_slice(identity.public_key());
        let signature = identity.sign(&Self::signed_bytes(
            role,
            channel,
            &public_key,
            name,
            platform,
        ));
        Ok(Self {
            public_key,
            name: name.to_owned(),
            platform,
            signature,
        })
    }

    /// Checks a hello received from the peer playing `sender`, and returns the
    /// device it describes. Refuses a hello signed for another connection, or
    /// for the other role (so a hello cannot be reflected back).
    pub fn verify(
        &self,
        sender: UpgradeRole,
        channel: &UpgradeChannel,
    ) -> Result<(PairedPeer, Platform), TrustError> {
        validate_name(&self.name).map_err(|_| TrustError::Malformed("device name"))?;
        let signed =
            Self::signed_bytes(sender, channel, &self.public_key, &self.name, self.platform);
        if !verify(&self.public_key, &signed, &self.signature) {
            return Err(TrustError::BadSignature);
        }
        Ok((
            PairedPeer {
                public_key: self.public_key,
                device_id: DeviceId::from_public_key(&self.public_key),
                name: self.name.clone(),
                platform: self.platform,
            },
            self.platform,
        ))
    }

    /// The role the receiver should expect the sender to claim, given its own.
    #[must_use]
    pub fn expected_sender(own: UpgradeRole) -> UpgradeRole {
        own.peer()
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        out.extend_from_slice(&self.public_key);
        out.push(u8::try_from(self.name.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(self.name.as_bytes());
        out.push(self.platform.as_u8());
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let malformed = TrustError::Malformed("upgrade hello");
        let (&version, rest) = bytes.split_first().ok_or(TrustError::Malformed("empty"))?;
        if version != VERSION || rest.len() < PUBLIC_KEY_LEN + 1 {
            return Err(malformed);
        }
        let (key, rest) = rest.split_at(PUBLIC_KEY_LEN);
        let (&name_len, rest) = rest
            .split_first()
            .ok_or(TrustError::Malformed("truncated"))?;
        let name_len = usize::from(name_len);
        if rest.len() != name_len + 1 + SIGNATURE_LEN {
            return Err(TrustError::Malformed("length"));
        }
        let (name, rest) = rest.split_at(name_len);
        let name = std::str::from_utf8(name)
            .map_err(|_| TrustError::Malformed("device name"))?
            .to_owned();
        validate_name(&name).map_err(|_| TrustError::Malformed("device name"))?;
        let (platform, signature) = rest.split_at(1);
        let mut public_key = [0u8; PUBLIC_KEY_LEN];
        public_key.copy_from_slice(key);
        let mut sig = [0u8; SIGNATURE_LEN];
        sig.copy_from_slice(signature);
        Ok(Self {
            public_key,
            name,
            platform: Platform::from_u8(platform[0]),
            signature: sig,
        })
    }
}

/// SHA-256 of a certificate, the long code's pin.
#[must_use]
pub fn certificate_fingerprint(certificate_der: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(digest(&SHA256, certificate_der).as_ref());
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::testing::MemoryKeyStore;

    fn identity() -> (Identity, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        (
            Identity::load_or_create(&MemoryKeyStore::new(), dir.path()).unwrap(),
            dir,
        )
    }

    fn channel(tag: u8) -> UpgradeChannel {
        UpgradeChannel {
            pinned_fingerprint: [1; 32],
            binding: [tag; 32],
        }
    }

    #[test]
    fn each_side_verifies_the_other() {
        let ((viewer, _a), (host, _b)) = (identity(), identity());
        let ch = channel(5);
        let v = UpgradeHello::new(
            &viewer,
            "Phone",
            Platform::Android,
            UpgradeRole::Viewer,
            &ch,
        )
        .unwrap();
        let h =
            UpgradeHello::new(&host, "Mac mini", Platform::MacOs, UpgradeRole::Host, &ch).unwrap();

        let (seen_by_host, platform) = UpgradeHello::decode(&v.encode())
            .unwrap()
            .verify(UpgradeRole::Viewer, &ch)
            .unwrap();
        assert_eq!(seen_by_host.public_key.as_slice(), viewer.public_key());
        assert_eq!(seen_by_host.name, "Phone");
        assert_eq!(platform, Platform::Android);
        let (seen_by_viewer, _) = h.verify(UpgradeRole::Host, &ch).unwrap();
        assert_eq!(seen_by_viewer.device_id, host.device_id());
    }

    #[test]
    fn a_hello_is_bound_to_its_connection_and_pinned_host() {
        let (viewer, _a) = identity();
        let hello = UpgradeHello::new(
            &viewer,
            "Phone",
            Platform::Android,
            UpgradeRole::Viewer,
            &channel(5),
        )
        .unwrap();
        // Another connection (relayed or replayed).
        assert!(matches!(
            hello.verify(UpgradeRole::Viewer, &channel(6)),
            Err(TrustError::BadSignature)
        ));
        // Another host's certificate.
        let other_host = UpgradeChannel {
            pinned_fingerprint: [2; 32],
            binding: [5; 32],
        };
        assert!(matches!(
            hello.verify(UpgradeRole::Viewer, &other_host),
            Err(TrustError::BadSignature)
        ));
    }

    #[test]
    fn a_hello_cannot_be_reflected_or_altered() {
        let (viewer, _a) = identity();
        let ch = channel(5);
        let hello = UpgradeHello::new(
            &viewer,
            "Phone",
            Platform::Android,
            UpgradeRole::Viewer,
            &ch,
        )
        .unwrap();
        // The host must not accept the viewer's own hello as the host's.
        assert!(
            hello
                .verify(UpgradeHello::expected_sender(UpgradeRole::Viewer), &ch)
                .is_err()
        );
        let mut renamed = hello.clone();
        renamed.name = "Admin".into();
        assert!(renamed.verify(UpgradeRole::Viewer, &ch).is_err());
        let mut swapped = hello;
        let (other, _b) = identity();
        swapped.public_key.copy_from_slice(other.public_key());
        assert!(swapped.verify(UpgradeRole::Viewer, &ch).is_err());
    }

    #[test]
    fn decoding_is_strict() {
        let (viewer, _a) = identity();
        let bytes = UpgradeHello::new(
            &viewer,
            "Phone",
            Platform::Android,
            UpgradeRole::Viewer,
            &channel(1),
        )
        .unwrap()
        .encode();
        assert!(UpgradeHello::decode(&bytes).is_ok());
        assert!(UpgradeHello::decode(&bytes[..bytes.len() - 1]).is_err());
        let mut extra = bytes.clone();
        extra.push(0);
        assert!(UpgradeHello::decode(&extra).is_err());
        let mut bad_version = bytes;
        bad_version[0] = 9;
        assert!(UpgradeHello::decode(&bad_version).is_err());
        assert!(UpgradeHello::decode(&[]).is_err());
    }
}
