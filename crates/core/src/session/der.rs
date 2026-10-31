//! Reads the Ed25519 public key out of a device certificate.
//!
//! A strict walk of exactly the structure our own certificates have. Anything
//! that differs (BER lengths, extra bytes, another key type) is refused, so the
//! key returned is the key webpki verifies the TLS handshake signature with,
//! never one a hostile certificate smuggled into an extension.

use crate::identity::PUBLIC_KEY_LEN;

const SEQUENCE: u8 = 0x30;
const INTEGER: u8 = 0x02;
const BIT_STRING: u8 = 0x03;
const EXPLICIT_VERSION: u8 = 0xa0;
/// `AlgorithmIdentifier { id-Ed25519 }`.
const ED25519_ALGORITHM: [u8; 7] = [0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70];

/// One DER element: its tag, its content and what follows it.
fn element(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    if tag & 0x1f == 0x1f {
        return None; // multi-byte tags do not occur in the fields we read
    }
    let (&first, rest) = rest.split_first()?;
    let (len, rest) = if first < 0x80 {
        (usize::from(first), rest)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 3 || rest.len() < count || rest[0] == 0 {
            return None; // indefinite or non-minimal length
        }
        let len = rest[..count]
            .iter()
            .fold(0usize, |acc, b| (acc << 8) | usize::from(*b));
        if len < 0x80 {
            return None; // long form used for a short length
        }
        (len, &rest[count..])
    };
    if rest.len() < len {
        return None;
    }
    Some((tag, &rest[..len], &rest[len..]))
}

fn expect(input: &[u8], tag: u8) -> Option<(&[u8], &[u8])> {
    let (found, content, rest) = element(input)?;
    (found == tag).then_some((content, rest))
}

/// The Ed25519 subject public key of a DER X.509 certificate, if it has one.
pub(crate) fn ed25519_public_key(cert_der: &[u8]) -> Option<[u8; PUBLIC_KEY_LEN]> {
    let (certificate, trailing) = expect(cert_der, SEQUENCE)?;
    if !trailing.is_empty() {
        return None;
    }
    let (tbs, _) = expect(certificate, SEQUENCE)?;
    let mut fields = tbs;
    if let Some((EXPLICIT_VERSION, _, rest)) = element(fields) {
        fields = rest;
    }
    let (_, fields) = expect(fields, INTEGER)?; // serial number
    let (_, fields) = expect(fields, SEQUENCE)?; // signature algorithm
    let (_, fields) = expect(fields, SEQUENCE)?; // issuer
    let (_, fields) = expect(fields, SEQUENCE)?; // validity
    let (_, fields) = expect(fields, SEQUENCE)?; // subject
    let (spki, _) = expect(fields, SEQUENCE)?;

    let spki = spki.strip_prefix(&ED25519_ALGORITHM[..])?;
    let (bits, rest) = expect(spki, BIT_STRING)?;
    if !rest.is_empty() || bits.len() != PUBLIC_KEY_LEN + 1 || bits[0] != 0 {
        return None;
    }
    let mut key = [0u8; PUBLIC_KEY_LEN];
    key.copy_from_slice(&bits[1..]);
    Some(key)
}
