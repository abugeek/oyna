//! Scroll/drag motion hints (plan 12 R1).
//!
//! The host tells the viewer how the picture moved for the frame it is about
//! to send, so the viewer can shift the previous picture immediately instead of
//! guessing a per-app scroll gain. Regions are in stream pixels and carry a
//! signed shift; a viewer applies them to the last decoded frame and replaces
//! the prediction when the real frame arrives.
//!
//! Payload layout (big-endian):
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 1 | version, `1` |
//! | 1 | 1 | reserved, zero |
//! | 2 | 2 | region count |
//! | 4 | 4 | input sequence that caused the motion (0 when unknown) |
//! | 8 | 12 × count | regions |
//!
//! Each region is `x u16, y u16, width u16, height u16, dx i16, dy i16`.
//! Datagrams are unreliable and latest-wins: a lost hint only costs one
//! prediction, never media.

use thiserror::Error;

/// Wire version of a [`MotionHint`] payload.
pub const MOTION_HINT_VERSION: u8 = 1;

/// Prefix before the regions.
pub const MOTION_HINT_PREFIX: usize = 8;

/// One region's shift, in stream pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionRegion {
    /// Left edge in stream pixels.
    pub x: u16,
    /// Top edge in stream pixels.
    pub y: u16,
    /// Region width; zero is invalid.
    pub width: u16,
    /// Region height; zero is invalid.
    pub height: u16,
    /// Horizontal shift; positive moves right.
    pub dx: i16,
    /// Vertical shift; positive moves down (the same sign a positive wheel
    /// delta produces on the host).
    pub dy: i16,
}

/// The regions that moved with one frame.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MotionHint {
    /// The viewer input sequence that caused the motion, or `0`.
    pub input_seq: u32,
    /// At most [`MAX_MOTION_REGIONS`]; more is a protocol error.
    pub regions: Vec<MotionRegion>,
}

/// Most regions that fit in one datagram with the rest of the OYN2 header.
///
/// `(1200 - 44 - 8) / 12 = 95`; 64 keeps a margin for a future extension and
/// is far more than a desktop scroll needs.
pub const MAX_MOTION_REGIONS: usize = 64;

/// Extent rules shared by [`MotionHint::encode`] and [`MotionHint::decode`].
///
/// The origin-plus-extent must fit in `u16` (the wire field width) and neither
/// side may be zero. Checking the same predicate in both directions keeps a
/// payload the decoder accepts from being refused by the encoder.
fn extent_is_valid(region: &MotionRegion) -> bool {
    region.width != 0
        && region.height != 0
        && region.x.checked_add(region.width).is_some()
        && region.y.checked_add(region.height).is_some()
}

/// A malformed or unrepresentable motion hint.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MotionError {
    /// More than [`MAX_MOTION_REGIONS`] were offered.
    #[error("a motion hint may carry at most {MAX_MOTION_REGIONS} regions, got {0}")]
    TooManyRegions(usize),
    /// The payload is shorter than its own count claims.
    #[error("motion hint payload is truncated")]
    TooShort,
    /// A future version this build does not understand.
    #[error("unsupported motion hint version {0}")]
    BadVersion(u8),
    /// The count and the payload length disagree.
    #[error("motion hint length mismatch: count implies {expected} bytes, payload is {actual}")]
    LengthMismatch {
        /// Bytes the count implies.
        expected: usize,
        /// Actual payload length.
        actual: usize,
    },
    /// A region has a zero or overflowing extent.
    #[error("a motion region has an invalid extent")]
    BadRegion,
}

impl MotionHint {
    /// Number of bytes the regions occupy.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        MOTION_HINT_PREFIX + self.regions.len() * 12
    }

    /// Encodes the payload.
    ///
    /// # Errors
    ///
    /// [`MotionError::TooManyRegions`] or [`MotionError::BadRegion`].
    pub fn encode(&self) -> Result<Vec<u8>, MotionError> {
        if self.regions.len() > MAX_MOTION_REGIONS {
            return Err(MotionError::TooManyRegions(self.regions.len()));
        }
        let mut out = Vec::with_capacity(self.encoded_len());
        out.push(MOTION_HINT_VERSION);
        out.push(0);
        out.extend_from_slice(
            &u16::try_from(self.regions.len())
                .unwrap_or(u16::MAX)
                .to_be_bytes(),
        );
        out.extend_from_slice(&self.input_seq.to_be_bytes());
        for region in &self.regions {
            if !extent_is_valid(region) {
                return Err(MotionError::BadRegion);
            }
            out.extend_from_slice(&region.x.to_be_bytes());
            out.extend_from_slice(&region.y.to_be_bytes());
            out.extend_from_slice(&region.width.to_be_bytes());
            out.extend_from_slice(&region.height.to_be_bytes());
            out.extend_from_slice(&region.dx.to_be_bytes());
            out.extend_from_slice(&region.dy.to_be_bytes());
        }
        Ok(out)
    }

    /// Decodes a payload.
    ///
    /// # Errors
    ///
    /// An error for a truncated payload, an unknown version, a count that
    /// disagrees with the length, too many regions or an invalid extent.
    pub fn decode(payload: &[u8]) -> Result<Self, MotionError> {
        let prefix: [u8; MOTION_HINT_PREFIX] = payload
            .get(..MOTION_HINT_PREFIX)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(MotionError::TooShort)?;
        let version = prefix[0];
        if version != MOTION_HINT_VERSION {
            return Err(MotionError::BadVersion(version));
        }
        let count = usize::from(u16::from_be_bytes([prefix[2], prefix[3]]));
        let input_seq = u32::from_be_bytes([prefix[4], prefix[5], prefix[6], prefix[7]]);
        if count > MAX_MOTION_REGIONS {
            return Err(MotionError::TooManyRegions(count));
        }
        let expected = MOTION_HINT_PREFIX + count * 12;
        if expected != payload.len() {
            return Err(MotionError::LengthMismatch {
                expected,
                actual: payload.len(),
            });
        }
        let mut regions = Vec::with_capacity(count);
        let body = payload
            .get(MOTION_HINT_PREFIX..)
            .ok_or(MotionError::TooShort)?;
        for entry in body.as_chunks::<12>().0 {
            let region = MotionRegion {
                x: u16::from_be_bytes([entry[0], entry[1]]),
                y: u16::from_be_bytes([entry[2], entry[3]]),
                width: u16::from_be_bytes([entry[4], entry[5]]),
                height: u16::from_be_bytes([entry[6], entry[7]]),
                dx: i16::from_be_bytes([entry[8], entry[9]]),
                dy: i16::from_be_bytes([entry[10], entry[11]]),
            };
            if !extent_is_valid(&region) {
                return Err(MotionError::BadRegion);
            }
            regions.push(region);
        }
        Ok(Self { input_seq, regions })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(x: u16, y: u16, width: u16, height: u16, dx: i16, dy: i16) -> MotionRegion {
        MotionRegion {
            x,
            y,
            width,
            height,
            dx,
            dy,
        }
    }

    #[test]
    fn round_trips_regions_and_signs() {
        let hint = MotionHint {
            input_seq: 42,
            regions: vec![
                region(0, 100, 2560, 900, 0, 120),
                region(20, 40, 300, 200, -7, -240),
            ],
        };
        let payload = hint.encode().expect("encode");
        assert_eq!(payload.first(), Some(&MOTION_HINT_VERSION));
        assert_eq!(MotionHint::decode(&payload).expect("decode"), hint);
    }

    #[test]
    fn an_empty_hint_is_valid() {
        let hint = MotionHint::default();
        let payload = hint.encode().expect("encode");
        assert_eq!(payload.len(), MOTION_HINT_PREFIX);
        assert_eq!(MotionHint::decode(&payload).expect("decode"), hint);
    }

    #[test]
    fn refuses_more_regions_than_one_datagram_holds() {
        let hint = MotionHint {
            input_seq: 0,
            regions: vec![region(0, 0, 1, 1, 0, 0); MAX_MOTION_REGIONS + 1],
        };
        assert_eq!(
            hint.encode(),
            Err(MotionError::TooManyRegions(MAX_MOTION_REGIONS + 1))
        );
    }

    #[test]
    fn refuses_zero_or_overflowing_regions() {
        let zero = MotionHint {
            input_seq: 0,
            regions: vec![region(0, 0, 0, 10, 0, 0)],
        };
        assert_eq!(zero.encode(), Err(MotionError::BadRegion));
        let overflow = MotionHint {
            input_seq: 0,
            regions: vec![region(u16::MAX, 0, 2, 10, 0, 0)],
        };
        assert_eq!(overflow.encode(), Err(MotionError::BadRegion));
    }

    /// One-region payload built by hand, so a test can put bytes on the wire
    /// that [`MotionHint::encode`] would refuse.
    fn payload_with_region(x: u16, y: u16, width: u16, height: u16) -> Vec<u8> {
        let mut payload = vec![MOTION_HINT_VERSION, 0];
        payload.extend_from_slice(&1u16.to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        for value in [x, y, width, height] {
            payload.extend_from_slice(&value.to_be_bytes());
        }
        payload.extend_from_slice(&0i16.to_be_bytes());
        payload.extend_from_slice(&0i16.to_be_bytes());
        payload
    }

    #[test]
    fn decode_refuses_the_same_invalid_extents_as_encode() {
        // Zero extents are invalid in both directions.
        assert_eq!(
            MotionHint::decode(&payload_with_region(0, 0, 0, 10)),
            Err(MotionError::BadRegion)
        );
        assert_eq!(
            MotionHint::decode(&payload_with_region(0, 0, 10, 0)),
            Err(MotionError::BadRegion)
        );
        // An origin plus extent that does not fit the u16 wire field is refused
        // by the encoder, so a decoder that accepted it would be the only way
        // such a region could ever reach a renderer.
        assert_eq!(
            MotionHint::decode(&payload_with_region(u16::MAX, 0, 2, 10)),
            Err(MotionError::BadRegion)
        );
        assert_eq!(
            MotionHint::decode(&payload_with_region(0, u16::MAX, 10, 2)),
            Err(MotionError::BadRegion)
        );
        // The last representable region still decodes (end == u16::MAX).
        let accepted = payload_with_region(u16::MAX - 1, u16::MAX - 1, 1, 1);
        assert!(MotionHint::decode(&accepted).is_ok());
    }

    #[test]
    fn refuses_truncated_or_mismatched_payloads() {
        assert_eq!(MotionHint::decode(&[]), Err(MotionError::TooShort));
        let hint = MotionHint {
            input_seq: 1,
            regions: vec![region(0, 0, 10, 10, 0, 5)],
        };
        let payload = hint.encode().expect("encode");
        let truncated = payload.get(..payload.len() - 1).unwrap_or(&payload);
        assert_eq!(
            MotionHint::decode(truncated),
            Err(MotionError::LengthMismatch {
                expected: payload.len(),
                actual: payload.len() - 1
            })
        );
        let mut extra = payload.clone();
        extra.push(0);
        assert_eq!(
            MotionHint::decode(&extra),
            Err(MotionError::LengthMismatch {
                expected: payload.len(),
                actual: payload.len() + 1
            })
        );
    }

    #[test]
    fn refuses_a_future_version() {
        let mut payload = MotionHint::default().encode().expect("encode");
        if let Some(first) = payload.first_mut() {
            *first = MOTION_HINT_VERSION + 1;
        }
        assert_eq!(
            MotionHint::decode(&payload),
            Err(MotionError::BadVersion(MOTION_HINT_VERSION + 1))
        );
    }
}
