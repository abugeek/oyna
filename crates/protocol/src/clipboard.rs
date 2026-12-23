//! Clipboard and notice text packets.
//!
//! Clipboard text is truncated only at a Unicode scalar boundary so a receiver
//! never sees a split scalar. Notices keep the historic Windows-host behaviour
//! of writing the caller's bytes unchanged; the receiver enforces the
//! interoperable 2 KiB display bound.

use alloc::vec::Vec;

use crate::header::{PacketType, packet};

/// Maximum clipboard payload the host accepts.
pub const CLIPBOARD_LIMIT: usize = 65_536;
/// Header flag on a clipboard packet the host sent on its own, because its
/// clipboard changed while automatic sync is on (`CONTROL_CLIPBOARD_SYNC`).
///
/// A reply to `CONTROL_CLIPBOARD_READ` carries no flags. A viewer copies both
/// to its own clipboard; the flag only tells it not to announce a sync copy
/// the way it announces a fetch the person asked for.
pub const CLIPBOARD_FLAG_SYNC: u8 = 0x01;
/// Interoperable maximum for a notice payload.
pub const NOTICE_LIMIT: usize = 2_048;

/// Encode a clipboard packet, truncating at a scalar boundary without an
/// intermediate `String` allocation.
#[must_use]
pub fn clipboard_packet(text: &str) -> Vec<u8> {
    clipboard_packet_with_flags(text, 0)
}

/// [`clipboard_packet`] with header flags, such as [`CLIPBOARD_FLAG_SYNC`].
#[must_use]
pub fn clipboard_packet_with_flags(text: &str, flags: u8) -> Vec<u8> {
    let mut end = text.len().min(CLIPBOARD_LIMIT);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let slice = text.get(..end).unwrap_or_default();
    packet(PacketType::Clipboard.wire_id(), flags, slice.as_bytes())
}

/// Encode a notice packet.
#[must_use]
pub fn notice_packet(text: &str) -> Vec<u8> {
    packet(PacketType::Notice.wire_id(), 0, text.as_bytes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    #[test]
    fn clipboard_keeps_multibyte_scalars_whole() {
        let frame = clipboard_packet("hello ✓");
        assert_eq!(
            frame,
            crate::vectors::decode_hex("4f594e310e000000000000000000000968656c6c6f20e29c93")
                .expect("hex")
        );
        let payload = &frame[HEADER_SIZE..];
        assert_eq!(core::str::from_utf8(payload), Ok("hello ✓"));
    }

    #[test]
    fn clipboard_truncates_at_the_limit_without_splitting_a_scalar() {
        let text = "a".repeat(CLIPBOARD_LIMIT - 1) + "✔";
        let frame = clipboard_packet(&text);
        let payload = &frame[HEADER_SIZE..];
        assert_eq!(payload.len(), CLIPBOARD_LIMIT - 1);
        assert!(core::str::from_utf8(payload).is_ok());
    }

    #[test]
    fn notice_keeps_the_existing_bytes() {
        let frame = notice_packet("hello");
        assert_eq!(&frame[HEADER_SIZE..], b"hello");
        assert_eq!(frame[4], PacketType::Notice.wire_id());
    }
}
