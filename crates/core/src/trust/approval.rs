//! Approvals for headless hosts: a device with no screen asks the owner's other
//! devices, and trusts the answer because a device it already trusts signed it.

use std::time::Duration;

use super::record::Reader;
use super::{Permissions, Platform, TrustError};
use crate::identity::{Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN, verify};
use crate::pairing::validate_name;

/// How long a request waits for an answer.
pub const APPROVAL_LIFETIME: Duration = Duration::from_secs(120);

const LABEL: &[u8] = b"oyna-approval-v1";

/// "Someone wants to use this host." Sent by the host to the owner's devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub host_key: [u8; PUBLIC_KEY_LEN],
    pub requester_key: [u8; PUBLIC_KEY_LEN],
    pub requester_name: String,
    pub requester_platform: Platform,
    /// One-time value the approval must echo.
    pub nonce: [u8; 16],
    /// Unix seconds.
    pub expires_at: u64,
}

impl ApprovalRequest {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.host_key);
        out.extend_from_slice(&self.requester_key);
        out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out.push(self.requester_platform.as_u8());
        out.push(u8::try_from(self.requester_name.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(self.requester_name.as_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let host_key = reader.array()?;
        let requester_key = reader.array()?;
        let nonce = reader.array()?;
        let expires_at = u64::from_be_bytes(reader.array()?);
        let requester_platform = Platform::from_u8(reader.byte()?);
        let len = usize::from(reader.byte()?);
        let requester_name = std::str::from_utf8(reader.take(len)?)
            .map_err(|_| TrustError::Malformed("device name"))?
            .to_owned();
        validate_name(&requester_name).map_err(|_| TrustError::Malformed("device name"))?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self {
            host_key,
            requester_key,
            requester_name,
            requester_platform,
            nonce,
            expires_at,
        })
    }
}

/// "Yes, let that device in", signed by a device the host trusts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Approval {
    pub approver: [u8; PUBLIC_KEY_LEN],
    pub host_key: [u8; PUBLIC_KEY_LEN],
    pub requester_key: [u8; PUBLIC_KEY_LEN],
    pub nonce: [u8; 16],
    /// What the approver wants the requester to get; the host also limits it to
    /// what it grants the approver.
    pub permissions: Permissions,
    pub signature: [u8; SIGNATURE_LEN],
}

impl Approval {
    pub(super) fn sign(
        identity: &Identity,
        request: &ApprovalRequest,
        permissions: Permissions,
    ) -> Self {
        let mut approver = [0u8; PUBLIC_KEY_LEN];
        approver.copy_from_slice(identity.public_key());
        let mut approval = Self {
            approver,
            host_key: request.host_key,
            requester_key: request.requester_key,
            nonce: request.nonce,
            permissions,
            signature: [0; SIGNATURE_LEN],
        };
        approval.signature = identity.sign(&approval.signed_bytes());
        approval
    }

    pub(super) fn verify_signature(&self) -> bool {
        verify(&self.approver, &self.signed_bytes(), &self.signature)
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&self.approver);
        out.extend_from_slice(&self.host_key);
        out.extend_from_slice(&self.requester_key);
        out.extend_from_slice(&self.nonce);
        out.push(self.permissions.bits());
        out
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut out = LABEL.to_vec();
        out.extend_from_slice(&self.payload());
        out
    }

    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.payload();
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let approver = reader.array()?;
        let host_key = reader.array()?;
        let requester_key = reader.array()?;
        let nonce = reader.array()?;
        let permissions =
            Permissions::from_bits(reader.byte()?).ok_or(TrustError::Malformed("permissions"))?;
        let signature = reader.array()?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self {
            approver,
            host_key,
            requester_key,
            nonce,
            permissions,
            signature,
        })
    }
}
