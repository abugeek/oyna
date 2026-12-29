//! The Drop messages (OYN1 types 45-50, `docs/tasks/29-drop` section 3.3).
//!
//! | Type | Name | Direction | Payload |
//! |---|---|---|---|
//! | 45 | `dropHello` | both, first | `version u8, shows u8, tag u8`, then the 32-byte advertising key (tag 1) or `name_len u8, name` (tag 2) |
//! | 46 | `dropNear` | sender → receiver | `here u8`; when 1 also `kind u8, count u16` and optionally a 16×16 RGB grid |
//! | 47 | `dropMotion` | sender → receiver | `through u16, offset i16, speed i32` |
//! | 48 | `dropPreview` | sender → receiver | one JPEG |
//! | 49 | `dropShow` | sender → receiver | `port u16`: "open my screen, it is served on this port" |
//! | 50 | `dropShowReply` | receiver → sender | `status u8`, a [`ReplyStatus`] |
//!
//! They only travel on a Drop connection, next to the file messages (20-25).
//! `dropHello` holds an advertising key **or** a name, never both: the key is
//! for trusted devices only and the name is for nearby strangers only, so the
//! type makes sending the wrong one impossible.
//!
//! None of these messages starts, accepts or finishes a transfer. `dropShow`
//! carries no screen: after a yes the receiver opens an ordinary session, with
//! every check that has.

use alloc::string::String;
use alloc::vec::Vec;

use crate::adv_key::ADV_KEY_LEN;
use crate::files::{DATA_HEADER_LEN, DEFAULT_CHUNK_BYTES, DEFAULT_MAX_FILES, MAX_NAME_BYTES};
use crate::header::{PacketType, packet};
use crate::wire::{read_i16, read_i32, read_u16};
use crate::{ProtocolError, ReplyStatus, files};

/// The Drop version this build speaks.
pub const DROP_VERSION: u8 = 1;
/// The peer can draw the arriving photo from [`DropNear`] and [`DropMotion`].
pub const DROP_SHOWS_MOTION: u8 = 1;
/// The peer can draw a [`drop_preview_packet`].
pub const DROP_SHOWS_PREVIEW: u8 = 1 << 1;
/// The receiver holds this sender as one of My Devices, so a preview may come
/// before the answer. Sent anyway, an early preview closes the connection.
pub const DROP_EARLY_PREVIEW: u8 = 1 << 2;

/// Largest `dropHello` payload.
pub const MAX_DROP_HELLO: usize = 128;
/// Longest device name in a `dropHello`, in UTF-8 bytes.
pub const MAX_DROP_NAME: usize = 64;
/// Bytes in a colour grid: 16×16 RGB, row by row.
pub const DROP_GRID_LEN: usize = 16 * 16 * 3;
/// Exact `dropMotion` payload.
pub const DROP_MOTION_LEN: usize = 8;
/// Largest `dropPreview` payload.
pub const MAX_DROP_PREVIEW: usize = 64 * 1024;

const NEAR_HEADER: usize = 4;
const TAG_KEY: u8 = 1;
const TAG_NAME: u8 = 2;

/// Largest payload of `raw_type` on a Drop connection, or `None` for a type
/// that must close it. Check this before allocating for a declared length.
#[must_use]
pub const fn max_drop_payload(raw_type: u8) -> Option<usize> {
    match PacketType::from_wire(raw_type) {
        Some(PacketType::DeviceAction) => Some(9),
        Some(PacketType::SharedItem) => Some(32 * 1024),
        Some(PacketType::DropHello) => Some(MAX_DROP_HELLO),
        Some(PacketType::DropNear) => Some(NEAR_HEADER + DROP_GRID_LEN),
        Some(PacketType::DropMotion) => Some(DROP_MOTION_LEN),
        Some(PacketType::DropPreview) => Some(MAX_DROP_PREVIEW),
        Some(PacketType::DropShow | PacketType::Battery) => Some(2),
        Some(PacketType::DropShowReply) => Some(1),
        Some(PacketType::FileOffer) => {
            Some(files::OFFER_HEADER_LEN + DEFAULT_MAX_FILES as usize * (10 + MAX_NAME_BYTES))
        }
        Some(PacketType::FileReply) => Some(files::REPLY_LEN),
        Some(PacketType::FileData) => Some(DATA_HEADER_LEN + DEFAULT_CHUNK_BYTES as usize),
        Some(PacketType::FileCredit) => Some(files::CREDIT_LEN),
        Some(PacketType::FileCancel) => Some(files::CANCEL_LEN),
        Some(PacketType::FileDone) => Some(files::DONE_LEN),
        _ => None,
    }
}

/// Who the peer says it is, in a form that fits the connection.
#[derive(Clone, PartialEq, Eq)]
pub enum DropIntro {
    /// Between trusted devices: the secret advertising key.
    Trusted([u8; ADV_KEY_LEN]),
    /// Between nearby strangers: the device name, which nothing has proved.
    Nearby(String),
}

impl core::fmt::Debug for DropIntro {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Neither the key nor the name belongs in a log.
        f.write_str(match self {
            Self::Trusted(_) => "Trusted",
            Self::Nearby(_) => "Nearby",
        })
    }
}

/// `dropHello`: the first message in each direction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropHello {
    pub version: u8,
    /// `DROP_SHOWS_*` bits; unknown bits are ignored.
    pub shows: u8,
    pub intro: DropIntro,
}

impl DropHello {
    /// Encodes the frame.
    ///
    /// # Errors
    ///
    /// `invalid_payload` for a name that is empty, longer than
    /// [`MAX_DROP_NAME`], or holds a control character.
    pub fn packet(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = alloc::vec![self.version, self.shows];
        match &self.intro {
            DropIntro::Trusted(key) => {
                out.push(TAG_KEY);
                out.extend_from_slice(key);
            }
            DropIntro::Nearby(name) => {
                check_name(name)?;
                out.push(TAG_NAME);
                out.push(u8::try_from(name.len()).map_err(|_| invalid("dropHello"))?);
                out.extend_from_slice(name.as_bytes());
            }
        }
        Ok(packet(PacketType::DropHello.wire_id(), 0, &out))
    }

    /// Parses the payload.
    ///
    /// # Errors
    ///
    /// `invalid_payload` for version 0, an unknown tag, a bad name, or a
    /// length that does not match exactly.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let bad = || invalid("dropHello");
        if payload.len() > MAX_DROP_HELLO {
            return Err(bad());
        }
        let [version, shows, tag, rest @ ..] = payload else {
            return Err(bad());
        };
        if *version == 0 {
            return Err(bad());
        }
        let intro = match *tag {
            TAG_KEY => DropIntro::Trusted(rest.try_into().map_err(|_| bad())?),
            TAG_NAME => {
                let [len, name @ ..] = rest else {
                    return Err(bad());
                };
                if usize::from(*len) != name.len() {
                    return Err(bad());
                }
                let name = core::str::from_utf8(name).map_err(|_| bad())?;
                check_name(name)?;
                DropIntro::Nearby(String::from(name))
            }
            _ => return Err(bad()),
        };
        Ok(Self {
            version: *version,
            shows: *shows,
            intro,
        })
    }
}

/// What the sender is holding, for the receiving screen's icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropKind {
    Files,
    Photos,
    Videos,
}

/// `dropNear`: the sender started or let go of the gesture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DropNear {
    /// The person pulled back; nothing will come.
    Gone,
    Here {
        kind: DropKind,
        /// How many items, 1 to 256.
        count: u16,
        /// Raw 16×16 RGB pixels ([`DROP_GRID_LEN`] bytes). Never sent to, nor
        /// accepted from, a nearby stranger.
        grid: Option<Vec<u8>>,
    },
}

impl DropNear {
    /// Encodes the frame.
    ///
    /// # Errors
    ///
    /// `invalid_payload` for a count outside 1..=256 or a grid of another size.
    pub fn packet(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::new();
        match self {
            Self::Gone => out.push(0),
            Self::Here { kind, count, grid } => {
                check_count(*count)?;
                out.extend_from_slice(&[1, *kind as u8]);
                out.extend_from_slice(&count.to_be_bytes());
                if let Some(grid) = grid {
                    if grid.len() != DROP_GRID_LEN {
                        return Err(invalid("dropNear"));
                    }
                    out.extend_from_slice(grid);
                }
            }
        }
        Ok(packet(PacketType::DropNear.wire_id(), 0, &out))
    }

    /// Parses the payload. An unknown kind reads as [`DropKind::Files`].
    ///
    /// # Errors
    ///
    /// `invalid_payload` for a bad count, a partial grid or any other length.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let bad = || invalid("dropNear");
        match payload {
            [0] => Ok(Self::Gone),
            [1, kind, _, _, grid @ ..] => {
                let count = read_u16(payload, 2).ok_or_else(bad)?;
                check_count(count)?;
                if !grid.is_empty() && grid.len() != DROP_GRID_LEN {
                    return Err(bad());
                }
                Ok(Self::Here {
                    kind: match kind {
                        1 => DropKind::Photos,
                        2 => DropKind::Videos,
                        _ => DropKind::Files,
                    },
                    count,
                    grid: (!grid.is_empty()).then(|| grid.to_vec()),
                })
            }
            _ => Err(bad()),
        }
    }
}

/// `dropMotion`: where the photo is right now. Only for drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DropMotion {
    /// How much of the photo has passed the edge: 0 none, 65535 all of it.
    pub through: u16,
    /// Sideways distance from the middle, in 1/32767 of a phone's width (68 mm).
    pub offset: i16,
    /// Speed towards the other device, in thousandths of a photo's height a
    /// second. Negative while pulling back.
    pub speed: i32,
}

impl DropMotion {
    /// Encodes the frame.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        let mut out = [0u8; DROP_MOTION_LEN];
        out[..2].copy_from_slice(&self.through.to_be_bytes());
        out[2..4].copy_from_slice(&self.offset.to_be_bytes());
        out[4..].copy_from_slice(&self.speed.to_be_bytes());
        packet(PacketType::DropMotion.wire_id(), 0, &out)
    }

    /// Parses the payload.
    ///
    /// # Errors
    ///
    /// `invalid_payload` unless it is exactly [`DROP_MOTION_LEN`] bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let bad = || invalid("dropMotion");
        if payload.len() != DROP_MOTION_LEN {
            return Err(bad());
        }
        Ok(Self {
            through: read_u16(payload, 0).ok_or_else(bad)?,
            offset: read_i16(payload, 2).ok_or_else(bad)?,
            speed: read_i32(payload, 4).ok_or_else(bad)?,
        })
    }
}

/// Encodes a `dropPreview` frame.
///
/// # Errors
///
/// Same as [`decode_drop_preview`].
pub fn drop_preview_packet(jpeg: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    Ok(packet(
        PacketType::DropPreview.wire_id(),
        0,
        decode_drop_preview(jpeg)?,
    ))
}

/// Checks a `dropPreview` payload and returns the JPEG bytes. The pixels are
/// not decoded here; that is the platform's own image decoder.
///
/// # Errors
///
/// `invalid_payload` when it is over [`MAX_DROP_PREVIEW`] or not a JPEG.
pub fn decode_drop_preview(payload: &[u8]) -> Result<&[u8], ProtocolError> {
    if payload.len() > MAX_DROP_PREVIEW || !payload.starts_with(&[0xff, 0xd8, 0xff]) {
        return Err(invalid("dropPreview"));
    }
    Ok(payload)
}

/// `dropShow`: asks the other device to open this one's screen, which is
/// served on `port`.
#[must_use]
pub fn drop_show_packet(port: u16) -> Vec<u8> {
    packet(PacketType::DropShow.wire_id(), 0, &port.to_be_bytes())
}

/// Reads the port of a `dropShow`. The address is never in the message: it is
/// the one the connection came from.
///
/// # Errors
///
/// `invalid_payload` unless it is exactly one port that is not 0.
pub fn decode_drop_show(payload: &[u8]) -> Result<u16, ProtocolError> {
    match <[u8; 2]>::try_from(payload).map(u16::from_be_bytes) {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(invalid("dropShow")),
    }
}

/// `dropShowReply`: the person's answer to a `dropShow`.
#[must_use]
pub fn drop_show_reply_packet(status: ReplyStatus) -> Vec<u8> {
    packet(PacketType::DropShowReply.wire_id(), 0, &[status.wire_id()])
}

/// Reads a `dropShowReply`. A status this crate does not name is a no.
///
/// # Errors
///
/// `invalid_payload` unless it is exactly one byte.
pub fn decode_drop_show_reply(payload: &[u8]) -> Result<ReplyStatus, ProtocolError> {
    match payload {
        [status] => Ok(ReplyStatus::from_wire(*status).unwrap_or(ReplyStatus::Declined)),
        _ => Err(invalid("dropShowReply")),
    }
}

fn check_name(name: &str) -> Result<(), ProtocolError> {
    if name.is_empty() || name.len() > MAX_DROP_NAME || name.chars().any(char::is_control) {
        return Err(invalid("dropHello"));
    }
    Ok(())
}

const fn check_count(count: u16) -> Result<(), ProtocolError> {
    if count == 0 || count > DEFAULT_MAX_FILES {
        return Err(invalid("dropNear"));
    }
    Ok(())
}

const fn invalid(kind: &'static str) -> ProtocolError {
    ProtocolError::InvalidPayload { kind }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::decode_frame_exact;
    use alloc::string::ToString;
    use alloc::vec;

    fn payload(frame: &[u8], kind: PacketType) -> Vec<u8> {
        let frame = decode_frame_exact(frame).expect("frame");
        assert_eq!(frame.header.raw_type, kind.wire_id());
        assert!(frame.payload.len() <= max_drop_payload(kind.wire_id()).expect("allowed"));
        frame.payload.to_vec()
    }

    #[test]
    fn hello_round_trips_and_holds_a_key_or_a_name() {
        for intro in [
            DropIntro::Trusted([7; ADV_KEY_LEN]),
            DropIntro::Nearby("Aziz’s iPhone".to_string()),
            DropIntro::Nearby("x".repeat(MAX_DROP_NAME)),
        ] {
            let hello = DropHello {
                version: DROP_VERSION,
                shows: DROP_SHOWS_MOTION | 0x80,
                intro,
            };
            let bytes = payload(&hello.packet().expect("encode"), PacketType::DropHello);
            assert_eq!(DropHello::decode(&bytes), Ok(hello));
            // Any other length is refused.
            assert!(DropHello::decode(&bytes[..bytes.len() - 1]).is_err());
            assert!(DropHello::decode(&[&bytes[..], &[0]].concat()).is_err());
        }
    }

    #[test]
    fn hello_refuses_bad_names_tags_and_versions() {
        for name in ["", "a\nb", &"x".repeat(MAX_DROP_NAME + 1)] {
            let hello = DropHello {
                version: 1,
                shows: 0,
                intro: DropIntro::Nearby(name.to_string()),
            };
            assert!(hello.packet().is_err());
        }
        assert!(DropHello::decode(&[]).is_err());
        assert!(DropHello::decode(&[1, 0, 3]).is_err());
        assert!(DropHello::decode(&[1, 0, TAG_NAME, 1, 0xff]).is_err());
        assert!(DropHello::decode(&[0, 0, TAG_NAME, 1, b'a']).is_err());
        assert!(DropHello::decode(&[1; MAX_DROP_HELLO + 1]).is_err());
    }

    #[test]
    fn hello_debug_never_shows_the_key_or_the_name() {
        let text = alloc::format!(
            "{:?} {:?}",
            DropIntro::Trusted([0xab; ADV_KEY_LEN]),
            DropIntro::Nearby("Aziz".to_string())
        );
        assert_eq!(text, "Trusted Nearby");
    }

    #[test]
    fn near_round_trips_and_refuses_bad_counts_and_grids() {
        for near in [
            DropNear::Gone,
            DropNear::Here {
                kind: DropKind::Videos,
                count: 256,
                grid: None,
            },
            DropNear::Here {
                kind: DropKind::Photos,
                count: 1,
                grid: Some(vec![9; DROP_GRID_LEN]),
            },
        ] {
            let bytes = payload(&near.packet().expect("encode"), PacketType::DropNear);
            assert_eq!(DropNear::decode(&bytes), Ok(near));
        }
        for bad in [
            &[][..],
            &[0, 0],
            &[1],
            &[2, 0, 0, 1],
            &[1, 0, 0, 0],
            &[1, 0, 0xff, 0xff],
            &[1, 0, 0, 1, 5],
        ] {
            assert!(DropNear::decode(bad).is_err(), "{bad:?}");
        }
        let short = DropNear::Here {
            kind: DropKind::Photos,
            count: 1,
            grid: Some(vec![0; DROP_GRID_LEN - 1]),
        };
        assert!(short.packet().is_err());
    }

    #[test]
    fn motion_is_exactly_eight_bytes() {
        let motion = DropMotion {
            through: 40_000,
            offset: -12,
            speed: -70_000,
        };
        let bytes = payload(&motion.packet(), PacketType::DropMotion);
        assert_eq!(bytes.len(), DROP_MOTION_LEN);
        assert_eq!(DropMotion::decode(&bytes), Ok(motion));
        assert!(DropMotion::decode(&bytes[..7]).is_err());
        assert!(DropMotion::decode(&[0; 9]).is_err());
    }

    #[test]
    fn a_screen_request_is_one_port_and_its_answer_one_status() {
        let bytes = payload(&drop_show_packet(5901), PacketType::DropShow);
        assert_eq!(decode_drop_show(&bytes), Ok(5901));
        for bad in [&[][..], &[0, 0], &[1], &[1, 2, 3]] {
            assert!(decode_drop_show(bad).is_err(), "{bad:?}");
        }
        for status in [ReplyStatus::Accepted, ReplyStatus::Busy] {
            let bytes = payload(&drop_show_reply_packet(status), PacketType::DropShowReply);
            assert_eq!(decode_drop_show_reply(&bytes), Ok(status));
        }
        // Nothing unknown may ever read as a yes.
        assert_eq!(decode_drop_show_reply(&[200]), Ok(ReplyStatus::Declined));
        assert!(decode_drop_show_reply(&[]).is_err());
        assert!(decode_drop_show_reply(&[0, 0]).is_err());
    }

    #[test]
    fn a_preview_is_a_jpeg_within_the_cap() {
        let mut jpeg = vec![0u8; MAX_DROP_PREVIEW];
        jpeg[..3].copy_from_slice(&[0xff, 0xd8, 0xff]);
        let bytes = payload(
            &drop_preview_packet(&jpeg).expect("encode"),
            PacketType::DropPreview,
        );
        assert_eq!(decode_drop_preview(&bytes), Ok(&jpeg[..]));
        jpeg.push(0);
        assert!(decode_drop_preview(&jpeg).is_err());
        assert!(decode_drop_preview(b"\x89PNG").is_err());
    }

    #[test]
    fn only_drop_and_file_messages_are_allowed() {
        for raw in 0..=u8::MAX {
            let allowed = matches!(raw, 20..=25 | 45..=50 | 52..=54);
            assert_eq!(max_drop_payload(raw).is_some(), allowed, "type {raw}");
        }
    }
}
