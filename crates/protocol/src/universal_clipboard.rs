//! Single-offer clipboard connections. No text or identifiers in diagnostics.
use crate::{CLIPBOARD_LIMIT, PacketType as Type, decode_header, packet};
use alloc::vec::Vec;

pub type Id = [u8; 16];

#[derive(Clone, Copy)]
pub enum Expected {
    Ready,
    Announce,
    AnnounceOrPull,
    Pull(Id),
    Reply(Id, usize),
}

impl core::fmt::Debug for Expected {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("clipboard exchange")
    }
}

pub fn valid(text: &str) -> bool {
    (1..=CLIPBOARD_LIMIT).contains(&text.len()) && !text.contains('\0')
}

impl Expected {
    /// Exact fixed prefix size and remaining text size. Check before reading either.
    pub fn layout(self, header: &[u8; 16]) -> Option<(usize, usize)> {
        let h = decode_header(header).ok()?;
        if h.flags != 0 || h.reserved != 0 {
            return None;
        }
        let sizes = match (self, h.packet_type().ok()?) {
            (Self::Ready, Type::ClipboardReady) => (1usize, 0),
            (Self::Announce | Self::AnnounceOrPull, Type::ClipboardAnnounce) => (22, 0),
            (Self::Pull(_) | Self::AnnounceOrPull, Type::ClipboardPull)
            | (Self::Reply(..), Type::ClipboardGone) => (16, 0),
            (Self::Reply(_, n), Type::ClipboardText) if (1..=CLIPBOARD_LIMIT).contains(&n) => {
                (16, n)
            }
            _ => return None,
        };
        (sizes.0.checked_add(sizes.1)? == h.payload_len as usize).then_some(sizes)
    }

    /// Validate before allocating the text indicated by layout.
    pub fn accepts(self, prefix: &[u8]) -> bool {
        match self {
            Self::Ready => matches!(prefix, [0 | 1]),
            Self::AnnounceOrPull if prefix.len() == 16 => prefix != [0; 16],
            Self::Announce | Self::AnnounceOrPull => announcement(prefix).is_some(),
            Self::Pull(id) | Self::Reply(id, _) => id != [0; 16] && prefix == id,
        }
    }
}

pub fn announcement(bytes: &[u8]) -> Option<(Id, usize, u8)> {
    let b: &[u8; 22] = bytes.try_into().ok()?;
    let id = b[..16].try_into().ok()?;
    let n = u32::from_be_bytes(b[17..21].try_into().ok()?) as usize;
    (id != [0; 16]
        && b[16] == 1
        && (1..=CLIPBOARD_LIMIT).contains(&n)
        && (1..=120).contains(&b[21]))
    .then_some((id, n, b[21]))
}

pub fn ready(mode: u8) -> Vec<u8> {
    packet(Type::ClipboardReady.wire_id(), 0, &[mode])
}

pub fn announce(id: Id, n: usize, life: u8) -> Option<Vec<u8>> {
    let mut b = [0; 22];
    b[..16].copy_from_slice(&id);
    b[16] = 1;
    b[17..21].copy_from_slice(&u32::try_from(n).ok()?.to_be_bytes());
    b[21] = life;
    announcement(&b)?;
    Some(packet(Type::ClipboardAnnounce.wire_id(), 0, &b))
}

pub fn pull(id: Id) -> Option<Vec<u8>> {
    (id != [0; 16]).then(|| packet(Type::ClipboardPull.wire_id(), 0, &id))
}

pub fn reply(id: Id, text: Option<&str>) -> Option<Vec<u8>> {
    if id == [0; 16] {
        return None;
    }
    let Some(text) = text else {
        return Some(packet(Type::ClipboardGone.wire_id(), 0, &id));
    };
    if !valid(text) {
        return None;
    }
    Some(packet(
        Type::ClipboardText.wire_id(),
        0,
        &[id.as_slice(), text.as_bytes()].concat(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_frames() {
        let id = [1; 16];
        for (state, frame) in [
            (Expected::Ready, Some(ready(1))),
            (Expected::Ready, Some(ready(0))),
            (Expected::AnnounceOrPull, announce(id, 1, 1)),
            (Expected::AnnounceOrPull, pull(id)),
            (Expected::Announce, announce(id, 65536, 120)),
            (Expected::Pull(id), pull(id)),
            (Expected::Reply(id, 2), reply(id, Some("é"))),
            (Expected::Reply(id, 2), reply(id, None)),
        ] {
            let Some(mut frame) = frame else {
                unreachable!()
            };
            let Ok(header) = frame[..16].try_into() else {
                unreachable!()
            };
            let Some((n, t)) = state.layout(header) else {
                unreachable!()
            };
            assert!(state.accepts(&frame[16..16 + n]));
            assert_eq!(frame.len(), 16 + n + t);
            for i in [5, 6, 7, 15] {
                frame[i] ^= 1;
                assert!(
                    frame[..16]
                        .try_into()
                        .ok()
                        .and_then(|h| state.layout(h))
                        .is_none()
                );
                frame[i] ^= 1;
            }
        }
        assert!(!Expected::AnnounceOrPull.accepts(&[0; 16]));
        assert!(!Expected::Ready.accepts(&[2]));
        assert!(!Expected::Reply(id, 1).accepts(&[2; 16]));
        assert!(!Expected::Pull([0; 16]).accepts(&[0; 16]));
        assert!(reply(id, Some("a\0b")).is_none());
        for (n, s) in [(0, 1), (65537, 1), (1, 0), (1, 121)] {
            assert!(announce(id, n, s).is_none());
        }
        assert!(announce([0; 16], 1, 1).is_none());
        assert!(announcement(&[1; 21]).is_none());
    }
}
