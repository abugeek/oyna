//! Signed introductions and revocations.

use super::{Platform, TrustError};
use crate::identity::{verify, Identity, PUBLIC_KEY_LEN, SIGNATURE_LEN};
use crate::pairing::validate_name;

const LABEL: &[u8] = b"orchardpane-record-v1";
const KIND_INTRODUCTION: u8 = 1;
const KIND_REVOCATION: u8 = 2;

/// What a record says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordBody {
    /// "I trust this device."
    Introduction {
        subject: [u8; PUBLIC_KEY_LEN],
        name: String,
        platform: Platform,
    },
    /// "Remove this device."
    Revocation { subject: [u8; PUBLIC_KEY_LEN] },
}

/// A statement signed by a device's identity key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedRecord {
    pub signer: [u8; PUBLIC_KEY_LEN],
    /// Increases with every record the signer issues.
    pub counter: u64,
    /// Unix seconds; informational, never used to order records.
    pub issued_at: u64,
    pub body: RecordBody,
    pub signature: [u8; SIGNATURE_LEN],
}

impl SignedRecord {
    pub(super) fn sign(
        identity: &Identity,
        counter: u64,
        issued_at: u64,
        body: RecordBody,
    ) -> Self {
        let mut signer = [0u8; PUBLIC_KEY_LEN];
        signer.copy_from_slice(identity.public_key());
        let mut record = Self {
            signer,
            counter,
            issued_at,
            body,
            signature: [0; SIGNATURE_LEN],
        };
        record.signature = identity.sign(&record.signed_bytes());
        record
    }

    /// The device the record is about.
    #[must_use]
    pub fn subject(&self) -> [u8; PUBLIC_KEY_LEN] {
        match &self.body {
            RecordBody::Introduction { subject, .. } | RecordBody::Revocation { subject } => {
                *subject
            }
        }
    }

    pub(super) fn verify_signature(&self) -> bool {
        verify(&self.signer, &self.signed_bytes(), &self.signature)
    }

    fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(match self.body {
            RecordBody::Introduction { .. } => KIND_INTRODUCTION,
            RecordBody::Revocation { .. } => KIND_REVOCATION,
        });
        out.extend_from_slice(&self.signer);
        out.extend_from_slice(&self.counter.to_be_bytes());
        out.extend_from_slice(&self.issued_at.to_be_bytes());
        match &self.body {
            RecordBody::Introduction {
                subject,
                name,
                platform,
            } => {
                out.extend_from_slice(subject);
                out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
                out.extend_from_slice(name.as_bytes());
                out.push(platform.as_u8());
            }
            RecordBody::Revocation { subject } => out.extend_from_slice(subject),
        }
        out
    }

    fn signed_bytes(&self) -> Vec<u8> {
        let mut out = LABEL.to_vec();
        out.extend_from_slice(&self.payload());
        out
    }

    /// Serialises the record for sending or storing.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.payload();
        out.extend_from_slice(&self.signature);
        out
    }

    /// Parses a record strictly. The signature is checked when it is applied.
    pub fn decode(bytes: &[u8]) -> Result<Self, TrustError> {
        let mut reader = Reader(bytes);
        let kind = reader.byte()?;
        let signer = reader.array()?;
        let counter = u64::from_be_bytes(reader.array()?);
        let issued_at = u64::from_be_bytes(reader.array()?);
        let body = match kind {
            KIND_INTRODUCTION => {
                let subject = reader.array()?;
                let len = usize::from(reader.byte()?);
                let name = std::str::from_utf8(reader.take(len)?)
                    .map_err(|_| TrustError::Malformed("device name"))?
                    .to_owned();
                validate_name(&name).map_err(|_| TrustError::Malformed("device name"))?;
                RecordBody::Introduction {
                    subject,
                    name,
                    platform: Platform::from_u8(reader.byte()?),
                }
            }
            KIND_REVOCATION => RecordBody::Revocation {
                subject: reader.array()?,
            },
            _ => return Err(TrustError::Malformed("record kind")),
        };
        let signature = reader.array()?;
        if !reader.0.is_empty() {
            return Err(TrustError::Malformed("trailing bytes"));
        }
        Ok(Self {
            signer,
            counter,
            issued_at,
            body,
            signature,
        })
    }
}

pub(super) struct Reader<'a>(pub(super) &'a [u8]);

impl Reader<'_> {
    pub(super) fn take(&mut self, n: usize) -> Result<&[u8], TrustError> {
        if self.0.len() < n {
            return Err(TrustError::Malformed("truncated"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    pub(super) fn byte(&mut self) -> Result<u8, TrustError> {
        Ok(self.take(1)?[0])
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N], TrustError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }
}
