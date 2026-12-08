//! Wire messages of the pairing exchange.
//!
//! Framing (length prefix) belongs to the transport; these are the payloads.
//! Every message starts with a version byte and a tag byte. Decoding is strict:
//! exact lengths, valid names, nothing left over.

use super::PairingError;
use crate::identity::{PUBLIC_KEY_LEN, SIGNATURE_LEN};

/// Pairing protocol version carried in every message.
const VERSION: u8 = 3;
/// Longest device name, in bytes.
pub const MAX_NAME_LEN: usize = 64;

const TAG_COMMIT: u8 = 1;
const TAG_RESPONSE: u8 = 2;
const TAG_REVEAL: u8 = 3;
const TAG_CONFIRM: u8 = 4;
const TAG_REJECT: u8 = 5;
const TAG_SCAN_PROOF: u8 = 6;

/// Which trust tier a person chose on the compare-codes screen.
///
/// Ordered so the lower choice wins (`min(local, peer)`):
/// `Once < Saved < Mine`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum PairingTier {
    Once = 1,
    Saved = 2,
    Mine = 3,
}

impl PairingTier {
    pub(crate) const fn from_wire(byte: u8) -> Result<Self, PairingError> {
        match byte {
            1 => Ok(Self::Once),
            2 => Ok(Self::Saved),
            3 => Ok(Self::Mine),
            _ => Err(PairingError::Malformed("confirm tier")),
        }
    }
}

/// One pairing message.
#[derive(Clone, PartialEq, Eq)]
pub enum Message {
    /// Initiator to responder: identity, ephemeral key and a hash that commits
    /// the initiator to its random value before it sees the responder's.
    Commit {
        public_key: [u8; PUBLIC_KEY_LEN],
        ephemeral: [u8; 32],
        name: String,
        /// The sender's operating system, shown next to its name.
        platform: u8,
        commitment: [u8; 32],
        /// Optional offer id when initiating via scan to pair.
        offer_id: Option<[u8; 8]>,
    },
    /// Responder to initiator: identity, ephemeral key and random value.
    Response {
        public_key: [u8; PUBLIC_KEY_LEN],
        ephemeral: [u8; 32],
        name: String,
        platform: u8,
        nonce: [u8; 32],
    },
    /// Initiator to responder: the committed random value.
    Reveal { nonce: [u8; 32] },
    /// "My person accepted": a signature over the transcript by the sender's
    /// identity key, plus the [`PairingTier`] they chose (covered by the
    /// signature).
    Confirm {
        signature: [u8; SIGNATURE_LEN],
        tier: PairingTier,
    },
    /// "My person rejected, or the codes did not match."
    Reject,
    /// Scanner to host: proves the phone saw the one-time secret on the host's screen.
    ScanProof { mac: [u8; 32] },
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::Commit { .. } => "Commit",
            Self::Response { .. } => "Response",
            Self::Reveal { .. } => "Reveal",
            Self::Confirm { .. } => "Confirm",
            Self::Reject => "Reject",
            Self::ScanProof { .. } => "ScanProof",
        };
        f.debug_struct("Message")
            .field("kind", &kind)
            .finish_non_exhaustive()
    }
}

/// Checks a device name received from a peer or about to be sent.
pub(crate) fn validate_name(name: &str) -> Result<(), PairingError> {
    if name.is_empty() || name.len() > MAX_NAME_LEN || name.chars().any(char::is_control) {
        return Err(PairingError::Malformed("device name"));
    }
    Ok(())
}

impl Message {
    /// Serialises the message.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![VERSION];
        match self {
            Self::Commit {
                public_key,
                ephemeral,
                name,
                platform,
                commitment,
                offer_id,
            } => {
                out.push(TAG_COMMIT);
                out.extend_from_slice(public_key);
                out.extend_from_slice(ephemeral);
                out.extend_from_slice(commitment);
                push_name(&mut out, name);
                out.push(*platform);
                if let Some(id) = offer_id {
                    out.extend_from_slice(id);
                }
            }
            Self::Response {
                public_key,
                ephemeral,
                name,
                platform,
                nonce,
            } => {
                out.push(TAG_RESPONSE);
                out.extend_from_slice(public_key);
                out.extend_from_slice(ephemeral);
                out.extend_from_slice(nonce);
                push_name(&mut out, name);
                out.push(*platform);
            }
            Self::Reveal { nonce } => {
                out.push(TAG_REVEAL);
                out.extend_from_slice(nonce);
            }
            Self::Confirm { signature, tier } => {
                out.push(TAG_CONFIRM);
                out.extend_from_slice(signature);
                out.push(*tier as u8);
            }
            Self::Reject => out.push(TAG_REJECT),
            Self::ScanProof { mac } => {
                out.push(TAG_SCAN_PROOF);
                out.extend_from_slice(mac);
            }
        }
        out
    }

    /// Parses a message, rejecting anything that is not exactly well formed.
    pub fn decode(bytes: &[u8]) -> Result<Self, PairingError> {
        let mut reader = Reader(bytes);
        let version = reader.byte()?;
        if version == 2 {
            return Err(PairingError::Malformed("update Oyna"));
        }
        if version != VERSION {
            return Err(PairingError::Malformed("version"));
        }
        let message = match reader.byte()? {
            TAG_COMMIT => {
                let public_key = reader.array()?;
                let ephemeral = reader.array()?;
                let commitment = reader.array()?;
                let name = reader.name()?;
                let platform = reader.byte()?;
                let offer_id = if reader.0.len() >= 8 {
                    Some(reader.array()?)
                } else {
                    None
                };
                Self::Commit {
                    public_key,
                    ephemeral,
                    name,
                    platform,
                    commitment,
                    offer_id,
                }
            }
            TAG_RESPONSE => Self::Response {
                public_key: reader.array()?,
                ephemeral: reader.array()?,
                nonce: reader.array()?,
                name: reader.name()?,
                platform: reader.byte()?,
            },
            TAG_REVEAL => Self::Reveal {
                nonce: reader.array()?,
            },
            TAG_CONFIRM => {
                let signature = reader.array()?;
                let tier = PairingTier::from_wire(reader.byte()?)?;
                Self::Confirm { signature, tier }
            }
            TAG_REJECT => Self::Reject,
            TAG_SCAN_PROOF => Self::ScanProof {
                mac: reader.array()?,
            },
            _ => return Err(PairingError::Malformed("message tag")),
        };
        if !reader.0.is_empty() {
            return Err(PairingError::Malformed("trailing bytes"));
        }
        Ok(message)
    }
}

fn push_name(out: &mut Vec<u8>, name: &str) {
    // `validate_name` caps the length well below 256 before any send.
    out.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
    out.extend_from_slice(name.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], PairingError> {
        if self.0.len() < n {
            return Err(PairingError::Malformed("truncated"));
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8, PairingError> {
        Ok(self.take(1)?[0])
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], PairingError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn name(&mut self) -> Result<String, PairingError> {
        let len = usize::from(self.byte()?);
        let bytes = self.take(len)?;
        let name = std::str::from_utf8(bytes)
            .map_err(|_| PairingError::Malformed("device name"))?
            .to_owned();
        validate_name(&name)?;
        Ok(name)
    }
}
