//! A picture on the clipboard (type 51).
//!
//! The payload is one whole PNG or JPEG file, nothing around it: the first
//! bytes say which. Both ends look at the picture's own header before they
//! decode or keep it, so a small packet cannot ask for a huge bitmap.
//!
//! Nobody sends this to a peer that has not said it understands it. A host
//! offers `clipboardPictures` in its capabilities; a viewer sets
//! [`CLIPBOARD_TAKES_PICTURES`] in the value of `CONTROL_CLIPBOARD_READ` and
//! `CONTROL_CLIPBOARD_SYNC`, which older hosts read as plain "on".

use alloc::vec::Vec;

use crate::header::{PacketType, packet};

/// Largest picture either side sends or accepts, in bytes.
///
/// One picture is one packet, and the packets behind it wait for it, so this
/// stays small enough to cross home Wi-Fi in a blink. A bigger picture is sent
/// as a JPEG instead of being dropped.
pub const CLIPBOARD_PICTURE_LIMIT: usize = 4 * 1024 * 1024;
/// Most pixels a picture may hold; a 7680 x 4320 screen fits.
pub const CLIPBOARD_PICTURE_MAX_PIXELS: u64 = 40_000_000;
/// Longest side a picture may have.
pub const CLIPBOARD_PICTURE_MAX_SIDE: u32 = 16_384;
/// Bit in the value of the clipboard controls: this viewer takes pictures too.
pub const CLIPBOARD_TAKES_PICTURES: u32 = 0x02;

/// Bit in the value of `CONTROL_CLIPBOARD_READ`: the viewer looks by itself, not
/// because the person asked. A picture it already has stays where it is, and
/// so does a "nothing here".
pub const CLIPBOARD_ONLY_NEW_PICTURE: u32 = 0x04;

const PNG_MAGIC: [u8; 8] = *b"\x89PNG\r\n\x1a\n";

/// The two file formats a clipboard picture can have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PictureFormat {
    /// `image/png`.
    Png,
    /// `image/jpeg`.
    Jpeg,
}

/// What a picture's own header says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PictureInfo {
    /// The file format.
    pub format: PictureFormat,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// Reads the header of a clipboard picture.
///
/// `None` when it is neither PNG nor JPEG, too big in bytes or pixels, or cut
/// short before it says its size. Nothing is allocated.
#[must_use]
pub fn clipboard_picture_info(bytes: &[u8]) -> Option<PictureInfo> {
    if bytes.len() > CLIPBOARD_PICTURE_LIMIT {
        return None;
    }
    picture_info(bytes)
}

/// [`clipboard_picture_info`] without the byte limit: for a picture that is
/// still on this computer's clipboard and may be made smaller before it goes.
#[must_use]
pub fn picture_info(bytes: &[u8]) -> Option<PictureInfo> {
    let info = if bytes.starts_with(&PNG_MAGIC) {
        png_info(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        jpeg_info(bytes)
    } else {
        None
    }?;
    let fits = info.width > 0
        && info.height > 0
        && info.width <= CLIPBOARD_PICTURE_MAX_SIDE
        && info.height <= CLIPBOARD_PICTURE_MAX_SIDE
        && u64::from(info.width) * u64::from(info.height) <= CLIPBOARD_PICTURE_MAX_PIXELS;
    fits.then_some(info)
}

/// Encodes a clipboard picture packet, or `None` when the bytes are not a
/// picture the other side would accept.
#[must_use]
pub fn clipboard_picture_packet(bytes: &[u8], flags: u8) -> Option<Vec<u8>> {
    clipboard_picture_info(bytes)?;
    Some(packet(PacketType::ClipboardPicture.wire_id(), flags, bytes))
}

/// The IHDR chunk is always first: length, name, width, height.
fn png_info(bytes: &[u8]) -> Option<PictureInfo> {
    if bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    Some(PictureInfo {
        format: PictureFormat::Png,
        width: be_u32(bytes, 16)?,
        height: be_u32(bytes, 20)?,
    })
}

/// Walks the segments up to the frame header, which carries the size.
fn jpeg_info(bytes: &[u8]) -> Option<PictureInfo> {
    let mut at = 2_usize;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        match marker {
            // Fill bytes before a marker.
            0xff => at += 1,
            // SOF0..SOF15, without the Huffman, arithmetic and reserved ones.
            0xc0..=0xcf if !matches!(marker, 0xc4 | 0xc8 | 0xcc) => {
                return Some(PictureInfo {
                    format: PictureFormat::Jpeg,
                    height: u32::from(be_u16(bytes, at + 5)?),
                    width: u32::from(be_u16(bytes, at + 7)?),
                });
            }
            // Image data or the end before any frame header.
            0xd8..=0xda => return None,
            _ => {
                let length = usize::from(be_u16(bytes, at + 2)?);
                if length < 2 {
                    return None;
                }
                at = at.checked_add(2 + length)?;
            }
        }
    }
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at.checked_add(2)?)?;
    slice.try_into().ok().map(u16::from_be_bytes)
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    slice.try_into().ok().map(u32::from_be_bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = PNG_MAGIC.to_vec();
        bytes.extend_from_slice(&13_u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes
    }

    fn jpeg(width: u16, height: u16) -> Vec<u8> {
        // SOI, an APP0 segment, one fill byte, then SOF2.
        let mut bytes = alloc::vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 1, 2, 0xff];
        bytes.extend_from_slice(&[0xff, 0xc2, 0x00, 0x11, 8]);
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes
    }

    #[test]
    fn the_size_comes_from_the_picture_itself() {
        assert_eq!(
            clipboard_picture_info(&png(1920, 1080)),
            Some(PictureInfo {
                format: PictureFormat::Png,
                width: 1920,
                height: 1080
            })
        );
        assert_eq!(
            clipboard_picture_info(&jpeg(640, 480)),
            Some(PictureInfo {
                format: PictureFormat::Jpeg,
                width: 640,
                height: 480
            })
        );
    }

    #[test]
    fn a_picture_that_would_unpack_to_too_much_is_refused() {
        assert_eq!(clipboard_picture_info(&png(0, 10)), None);
        assert_eq!(clipboard_picture_info(&png(16_385, 1)), None);
        assert_eq!(clipboard_picture_info(&png(16_000, 16_000)), None);
        assert!(clipboard_picture_info(&png(7_680, 4_320)).is_some());
        let mut long = png(10, 10);
        long.resize(CLIPBOARD_PICTURE_LIMIT + 1, 0);
        assert_eq!(clipboard_picture_info(&long), None);
        assert!(picture_info(&long).is_some());
    }

    #[test]
    fn anything_else_or_cut_short_is_refused() {
        assert_eq!(clipboard_picture_info(b""), None);
        assert_eq!(clipboard_picture_info(b"GIF89a"), None);
        assert_eq!(clipboard_picture_info(b"hello, this is text"), None);
        for whole in [png(10, 10), jpeg(10, 10)] {
            for end in 0..whole.len() {
                assert_eq!(clipboard_picture_info(&whole[..end]), None, "{end}");
            }
        }
        // A segment that claims no length would never move on.
        assert_eq!(
            clipboard_picture_info(&[0xff, 0xd8, 0xff, 0xe0, 0, 0, 0xff, 0xe0]),
            None
        );
    }

    #[test]
    fn the_packet_is_the_file_and_nothing_else() {
        let picture = png(2, 3);
        let frame = clipboard_picture_packet(&picture, 1).unwrap();
        assert_eq!(frame[4], 51);
        assert_eq!(frame[5], 1);
        assert_eq!(&frame[HEADER_SIZE..], &picture[..]);
        assert_eq!(clipboard_picture_packet(b"no", 0), None);
    }
}
