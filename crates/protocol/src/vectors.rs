//! Hex helpers for the checked-in conformance corpus.
//!
//! The corpus stores every frame as lower-case hex so a failed byte comparison
//! is readable in a test log. These helpers are tiny on purpose; the crate has
//! no other reason to depend on a hex package.

use alloc::string::String;
use alloc::vec::Vec;

use thiserror::Error;

/// Hex decoding failures.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HexError {
    /// A hex string must have an even number of characters.
    #[error("hex string has an odd length of {length} characters")]
    OddLength { length: usize },
    /// One character is not `0-9`, `a-f`, or `A-F`.
    #[error("invalid hex digit at byte {offset}")]
    InvalidDigit { offset: usize },
}

/// Decode lower-case or upper-case hex into bytes.
///
/// # Errors
///
/// `odd_length` or `invalid_digit`.
pub fn decode_hex(text: &str) -> Result<Vec<u8>, HexError> {
    let digits = text.as_bytes();
    if !digits.len().is_multiple_of(2) {
        return Err(HexError::OddLength {
            length: digits.len(),
        });
    }
    let mut out = Vec::with_capacity(digits.len() / 2);
    let mut offset = 0;
    while offset < digits.len() {
        let high = hex_value(digits[offset]).ok_or(HexError::InvalidDigit { offset })?;
        let low =
            hex_value(digits[offset + 1]).ok_or(HexError::InvalidDigit { offset: offset + 1 })?;
        out.push((high << 4) | low);
        offset += 2;
    }
    Ok(out)
}

/// Encode bytes as lower-case hex.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrips_the_corpus_digits() {
        assert_eq!(decode_hex("4f594e31").expect("hex"), b"OYN1");
        assert_eq!(encode_hex(b"OYN1"), "4f594e31");
        assert_eq!(decode_hex("4F594E31").expect("hex"), b"OYN1");
        assert_eq!(decode_hex("").expect("empty"), Vec::<u8>::new());
    }

    #[test]
    fn bad_hex_is_reported() {
        assert_eq!(decode_hex("abc"), Err(HexError::OddLength { length: 3 }));
        assert_eq!(decode_hex("0g"), Err(HexError::InvalidDigit { offset: 1 }));
    }
}
