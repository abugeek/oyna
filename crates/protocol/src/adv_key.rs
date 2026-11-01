//! `ADV_KEY` (OYN1 type 29): a host's advertising key, for its own devices.
//!
//! Plan 14 section A makes the mDNS advertisement anonymous: a stranger sees a
//! daily `rid` and a neutral label, never a name or a permanent identifier.
//! The devices that already trust the host learn the 32-byte key behind that
//! `rid` over the mutually authenticated session, so they can recognise the
//! host before connecting. The key is secret: it MUST only be sent on a
//! session whose peer passed the trust check, never on a one-off, pinned-code
//! or unauthenticated connection.
//!
//! The payload is exactly the 32 key bytes. The OYN1 frame travels inside TLS,
//! which is what seals it; there is no second envelope (the same framing the
//! other OYN1 messages use). A host that has not advertised `advKey` in its
//! capabilities never sends this type, and a receiver ignores a type it does
//! not know.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Length of the advertising key, in bytes.
pub const ADV_KEY_LEN: usize = 32;

/// Encodes one `ADV_KEY` frame.
#[must_use]
pub fn adv_key_packet(key: &[u8; ADV_KEY_LEN]) -> Vec<u8> {
    packet(PacketType::AdvKey.wire_id(), 0, key)
}

/// Parses an `ADV_KEY` payload.
///
/// # Errors
///
/// `invalid_payload` unless the payload is exactly 32 bytes.
pub fn decode_adv_key(payload: &[u8]) -> Result<[u8; ADV_KEY_LEN], ProtocolError> {
    <[u8; ADV_KEY_LEN]>::try_from(payload)
        .map_err(|_| ProtocolError::InvalidPayload { kind: "advKey" })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::header::{HEADER_SIZE, decode_frame_exact};

    #[test]
    fn the_packet_round_trips_and_is_exactly_the_key() {
        let key = [0x5au8; ADV_KEY_LEN];
        let encoded = adv_key_packet(&key);
        let frame = decode_frame_exact(&encoded).expect("one frame");
        assert_eq!(frame.header.raw_type, PacketType::AdvKey.wire_id());
        assert_eq!(frame.payload.len(), ADV_KEY_LEN);
        assert_eq!(frame.consumed, HEADER_SIZE + ADV_KEY_LEN);
        assert_eq!(decode_adv_key(frame.payload).expect("key"), key);
    }

    #[test]
    fn short_and_long_payloads_are_refused() {
        assert!(decode_adv_key(&[0u8; ADV_KEY_LEN - 1]).is_err());
        assert!(decode_adv_key(&[0u8; ADV_KEY_LEN + 1]).is_err());
        assert_eq!(
            decode_adv_key(&[0u8; 4]).unwrap_err().code(),
            "invalid_payload"
        );
    }
}
