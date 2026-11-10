//! The pure functions behind pairing: commitment, transcript hash, and the
//! code and emblem both screens show.
//!
//! # Specification
//!
//! Every field below is hashed with a 2-byte big-endian length prefix.
//!
//! ```text
//! commitment = SHA-256("oyna-pairing-commit-v1"
//!                      | initiator public key | initiator ephemeral | initiator name
//!                      | initiator nonce)
//! transcript = SHA-256("oyna-pairing-transcript-v1" | channel binding
//!                      | initiator public key | ephemeral | name
//!                      | responder public key | ephemeral | name
//!                      | initiator nonce | responder nonce)
//! prk        = HKDF-Extract(salt = transcript, ikm = X25519 shared secret)
//! code       = (u64 big-endian of HKDF-Expand(prk, "code", 8)) mod 1_000_000
//! emblem     = HKDF-Expand(prk, "emblem", 16)
//! ```
//!
//! The channel binding is the TLS 1.3 exporter value for the connection the
//! exchange runs over, so a relayed exchange (two TLS connections) gives the
//! two sides different transcripts.
//!
//! The emblem is 4 slots; slot `i` uses seed byte `i`: shape = `b & 7`,
//! color = `(b >> 3) & 7`. How each shape and color looks is up to the
//! native renderer; the slots are what must match on both screens.

use ring::digest::{Context, SHA256};
use ring::hkdf::{HKDF_SHA256, KeyType, Prk, Salt};

use super::PairingError;
use crate::identity::PUBLIC_KEY_LEN;

/// TLS exporter label both sides use to obtain the channel binding.
pub const EXPORTER_LABEL: &str = "oyna-pairing-v1";
/// Length of the emblem seed in bytes.
pub const EMBLEM_SEED_LEN: usize = 16;
/// Number of digits in the code.
pub const CODE_DIGITS: usize = 6;

const COMMIT_LABEL: &[u8] = b"oyna-pairing-commit-v1";
const TRANSCRIPT_LABEL: &[u8] = b"oyna-pairing-transcript-v1";
const CONFIRM_LABEL: &[u8] = b"oyna-pairing-confirm-v1";
const ONCE_LABEL: &[u8] = b"once";

/// What both screens show.
#[derive(Clone, PartialEq, Eq)]
pub struct Confirmation {
    /// Six decimal digits, zero padded.
    pub digits: String,
    /// Seed for the emblem; see [`Emblem::from_seed`].
    pub emblem_seed: [u8; EMBLEM_SEED_LEN],
}

impl std::fmt::Debug for Confirmation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Confirmation")
            .field("digits", &self.digits)
            .finish_non_exhaustive()
    }
}

/// The four-slot emblem both screens draw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Emblem {
    /// Shape index per slot, 0..8.
    pub shapes: [u8; 4],
    /// Color index per slot, 0..8.
    pub colors: [u8; 4],
}

impl Emblem {
    /// Reads the slots out of an emblem seed.
    #[must_use]
    pub fn from_seed(seed: &[u8; EMBLEM_SEED_LEN]) -> Self {
        let mut shapes = [0u8; 4];
        let mut colors = [0u8; 4];
        for (i, byte) in seed.iter().take(4).enumerate() {
            shapes[i] = byte & 7;
            colors[i] = (byte >> 3) & 7;
        }
        Self { shapes, colors }
    }
}

/// One side's contribution to the exchange, borrowed for hashing.
pub(super) struct PartyRef<'a> {
    pub public_key: &'a [u8; PUBLIC_KEY_LEN],
    pub ephemeral: &'a [u8; 32],
    pub name: &'a str,
}

fn field(context: &mut Context, bytes: &[u8]) {
    // Fields are at most a few dozen bytes; the cast cannot truncate.
    context.update(&(bytes.len() as u16).to_be_bytes());
    context.update(bytes);
}

fn party(context: &mut Context, p: &PartyRef<'_>) {
    field(context, p.public_key);
    field(context, p.ephemeral);
    field(context, p.name.as_bytes());
}

fn finish(context: Context) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(context.finish().as_ref());
    out
}

pub(super) fn commitment(initiator: &PartyRef<'_>, nonce: &[u8; 32]) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    field(&mut context, COMMIT_LABEL);
    party(&mut context, initiator);
    field(&mut context, nonce);
    finish(context)
}

pub(super) fn transcript_hash(
    channel_binding: &[u8; 32],
    initiator: &PartyRef<'_>,
    responder: &PartyRef<'_>,
    initiator_nonce: &[u8; 32],
    responder_nonce: &[u8; 32],
) -> [u8; 32] {
    let mut context = Context::new(&SHA256);
    field(&mut context, TRANSCRIPT_LABEL);
    field(&mut context, channel_binding);
    party(&mut context, initiator);
    party(&mut context, responder);
    field(&mut context, initiator_nonce);
    field(&mut context, responder_nonce);
    finish(context)
}

/// The bytes a device signs to say "my person accepted".
pub(super) fn confirm_message(
    signer_is_initiator: bool,
    transcript: &[u8; 32],
    once: bool,
) -> Vec<u8> {
    let mut out = CONFIRM_LABEL.to_vec();
    out.push(u8::from(signer_is_initiator));
    out.extend_from_slice(transcript);
    // A one-time confirm signs one more byte, so the choice cannot be stripped
    // or added in transit. A normal confirm signs exactly what it always did.
    if once {
        out.extend_from_slice(ONCE_LABEL);
    }
    out
}

/// Compares two byte strings without leaking where they differ.
pub(super) fn equal(a: &[u8], b: &[u8]) -> bool {
    // Lengths are public; contents are compared without early exit.
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

struct Len(usize);

impl KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand(prk: &Prk, info: &[u8], out: &mut [u8]) -> Result<(), PairingError> {
    prk.expand(&[info], Len(out.len()))
        .and_then(|okm| okm.fill(out))
        .map_err(|_| PairingError::Crypto)
}

/// Turns the transcript and the X25519 shared secret into the code and emblem.
pub(super) fn confirmation(
    transcript: &[u8; 32],
    shared_secret: &[u8],
) -> Result<Confirmation, PairingError> {
    let prk = Salt::new(HKDF_SHA256, transcript).extract(shared_secret);
    let mut code_bytes = [0u8; 8];
    expand(&prk, b"code", &mut code_bytes)?;
    let code = u64::from_be_bytes(code_bytes) % 1_000_000;
    let mut emblem_seed = [0u8; EMBLEM_SEED_LEN];
    expand(&prk, b"emblem", &mut emblem_seed)?;
    Ok(Confirmation {
        digits: format!("{code:06}"),
        emblem_seed,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// Expected values were computed with an independent Python implementation
    /// (hashlib/hmac). Inputs of the published vector: one repeated byte per field, so they are
    /// easy to re-create in another language.
    #[test]
    fn published_vector() {
        let channel = [0x01; 32];
        let (ipk, ieph) = ([0x11; 32], [0x12; 32]);
        let (rpk, reph) = ([0x21; 32], [0x22; 32]);
        let (ra, rb) = ([0xa1; 32], [0xb1; 32]);
        let shared = [0x33u8; 32];
        let initiator = PartyRef {
            public_key: &ipk,
            ephemeral: &ieph,
            name: "Mac mini",
        };
        let responder = PartyRef {
            public_key: &rpk,
            ephemeral: &reph,
            name: "Windows PC",
        };
        let commit = commitment(&initiator, &ra);
        let transcript = transcript_hash(&channel, &initiator, &responder, &ra, &rb);
        let result = confirmation(&transcript, &shared).unwrap();

        assert_eq!(commit.to_vec(), hex(EXPECTED_COMMITMENT));
        assert_eq!(transcript.to_vec(), hex(EXPECTED_TRANSCRIPT));
        assert_eq!(result.digits, EXPECTED_DIGITS);
        assert_eq!(result.emblem_seed.to_vec(), hex(EXPECTED_EMBLEM_SEED));
    }

    #[test]
    fn emblem_slots_come_from_the_first_four_seed_bytes() {
        let mut seed = [0u8; EMBLEM_SEED_LEN];
        seed[..4].copy_from_slice(&[0b0001_1010, 0b0011_1111, 0, 0b0000_0101]);
        let emblem = Emblem::from_seed(&seed);
        assert_eq!(emblem.shapes, [2, 7, 0, 5]);
        assert_eq!(emblem.colors, [3, 7, 0, 0]);
    }

    /// Keep in step with `docs/design/emblem.md` and the Android/Swift tests.
    #[test]
    fn shared_emblem_test_vector() {
        let seed = [
            0x1f, 0x2e, 0x3d, 0x4c, 0x5b, 0x6a, 0x79, 0x88, 0xa1, 0xb2, 0xc3, 0xd4, 0xe5, 0xf6,
            0x07, 0x18,
        ];
        let emblem = Emblem::from_seed(&seed);
        assert_eq!(emblem.shapes, [7, 6, 5, 4]);
        assert_eq!(emblem.colors, [3, 5, 7, 1]);
    }

    const EXPECTED_COMMITMENT: &str =
        "c2630c1c1f22160717efc21014b282ac02af7efb0ba054a52bf53c28e9056296";
    const EXPECTED_TRANSCRIPT: &str =
        "eb40e5f960705982949ebe8e8a103da4b7b7afcb419b0b58b1078a2b2abcacf3";
    const EXPECTED_DIGITS: &str = "643827";
    const EXPECTED_EMBLEM_SEED: &str = "1c94d2f136ee81320f48b27499530f2e";
}
