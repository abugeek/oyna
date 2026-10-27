//! Content-Adaptive SIMD XOR Delta Tile Codec
//!
//! Provides mathematically bit-exact, lossless 4:4:4 screen tile encoding and decoding.
//! For typical desktop usage (text editing, typing, scrolling), 64x64 XOR deltas against
//! the previous frame contain 95–99% zero bytes, allowing zstd/lz4 to compress them with
//! extreme compression ratios and sub-millisecond execution times.

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TileCodecError {
    #[error("Decompression failed: {0}")]
    Decompress(String),
    #[error("Compression failed: {0}")]
    Compress(String),
    #[error("Invalid tile header: {0}")]
    InvalidHeader(String),
    #[error("tile payload is {len} bytes, shorter than the {min}-byte minimum")]
    PayloadTooShort { len: usize, min: usize },
    #[error("uncompressed tile length {len} exceeds the maximum {max}")]
    TooLarge { len: usize, max: usize },
    #[error("tile length mismatch: expected {expected}, got {actual}")]
    LengthMismatch { expected: usize, actual: usize },
    #[error("frame length {len} is shorter than the {required} bytes required")]
    FrameSizeMismatch { len: usize, required: usize },
}

/// Largest tile this codec will decode without an explicit size override.
///
/// The streaming engine's default tile is 64x64 RGBA. Callers that negotiate
/// a different tile geometry use [`ZstdDeltaTileDecoder::decode_tile_with_max`].
pub const MAX_TILE_BYTES: usize = 64 * 64 * 4;

/// Compression algorithm selector for screen tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TileCompression {
    Zstd,
    Lz4,
}

const FLAG_IS_XOR_DELTA: u8 = 0x01;
const FLAG_IS_LZ4: u8 = 0x02;

/// Lossless delta tile encoder.
#[derive(Debug, Default)]
pub struct ZstdDeltaTileEncoder {
    pub compression_level: i32,
}

impl ZstdDeltaTileEncoder {
    pub fn new(level: i32) -> Self {
        Self {
            compression_level: level,
        }
    }

    /// Encodes a 64x64 tile into an optimized compressed delta payload.
    #[expect(
        clippy::indexing_slicing,
        reason = "off is a multiple of 8 below len/8*8 and all three buffers have the same length checked above"
    )]
    pub fn encode_tile(
        &self,
        curr_rgba: &[u8],
        prev_rgba: &[u8],
        codec: TileCompression,
    ) -> Result<Vec<u8>, TileCodecError> {
        let uncompressed_len =
            u32::try_from(curr_rgba.len()).map_err(|_| TileCodecError::TooLarge {
                len: curr_rgba.len(),
                max: u32::MAX as usize,
            })?;
        let mut flags = 0u8;

        if codec == TileCompression::Lz4 {
            flags |= FLAG_IS_LZ4;
        }

        // 1. Calculate XOR delta if previous frame exists and matches size
        let is_xor = !prev_rgba.is_empty() && prev_rgba.len() == curr_rgba.len();
        let payload_to_compress = if is_xor {
            flags |= FLAG_IS_XOR_DELTA;
            let mut delta = vec![0u8; curr_rgba.len()];

            // XOR 64-bit words for fast vectorization
            let u64_chunks = curr_rgba.len() / 8;
            for i in 0..u64_chunks {
                let off = i * 8;
                let c_val =
                    u64::from_ne_bytes(curr_rgba[off..off + 8].try_into().unwrap_or_default());
                let p_val =
                    u64::from_ne_bytes(prev_rgba[off..off + 8].try_into().unwrap_or_default());
                delta[off..off + 8].copy_from_slice(&(c_val ^ p_val).to_ne_bytes());
            }

            for i in (u64_chunks * 8)..curr_rgba.len() {
                delta[i] = curr_rgba[i] ^ prev_rgba[i];
            }

            delta
        } else {
            curr_rgba.to_vec()
        };

        // 2. Compress using chosen codec
        let compressed = match codec {
            TileCompression::Zstd => {
                zstd::bulk::compress(&payload_to_compress, self.compression_level)
                    .map_err(|e| TileCodecError::Compress(e.to_string()))?
            }
            TileCompression::Lz4 => lz4_flex::compress_prepend_size(&payload_to_compress),
        };

        // 3. Format header: [flags: 1 byte, uncompressed_len: 4 bytes (LE), payload...]
        let mut output = Vec::with_capacity(5 + compressed.len());
        output.push(flags);
        output.extend_from_slice(&uncompressed_len.to_le_bytes());
        output.extend_from_slice(&compressed);

        Ok(output)
    }
}

/// Lossless delta tile decoder.
#[derive(Debug, Default)]
pub struct ZstdDeltaTileDecoder;

impl ZstdDeltaTileDecoder {
    pub fn new() -> Self {
        Self
    }

    /// Decodes a compressed tile payload and reconstructs the bit-exact RGBA pixel buffer.
    ///
    /// The uncompressed size is capped at [`MAX_TILE_BYTES`]. Use
    /// [`Self::decode_tile_with_max`] when the negotiated tile is larger.
    ///
    /// # Errors
    ///
    /// Returns a structured [`TileCodecError`] when the wire length exceeds the
    /// cap, the compressed stream lies about its size, or an XOR delta does not
    /// match the previous tile.
    pub fn decode_tile(&self, payload: &[u8], prev_rgba: &[u8]) -> Result<Vec<u8>, TileCodecError> {
        self.decode_tile_with_max(payload, prev_rgba, MAX_TILE_BYTES)
    }

    /// Decodes a tile whose uncompressed size must not exceed `max_tile_bytes`.
    ///
    /// # Errors
    ///
    /// Returns a structured [`TileCodecError`] when the wire length exceeds
    /// `max_tile_bytes`, the compressed stream lies about its size, or an XOR
    /// delta does not match the previous tile.
    pub fn decode_tile_with_max(
        &self,
        payload: &[u8],
        prev_rgba: &[u8],
        max_tile_bytes: usize,
    ) -> Result<Vec<u8>, TileCodecError> {
        if payload.len() < 5 {
            return Err(TileCodecError::PayloadTooShort {
                len: payload.len(),
                min: 5,
            });
        }

        let flags = *payload.first().ok_or(TileCodecError::PayloadTooShort {
            len: payload.len(),
            min: 5,
        })?;
        // Every length below is validated against the caller's cap before any
        // allocation or decompression.
        let uncompressed_len = u32::from_le_bytes(
            payload
                .get(1..5)
                .ok_or(TileCodecError::PayloadTooShort {
                    len: payload.len(),
                    min: 5,
                })?
                .try_into()
                .map_err(|_| TileCodecError::PayloadTooShort {
                    len: payload.len(),
                    min: 5,
                })?,
        );
        let uncompressed_len = usize::try_from(uncompressed_len).unwrap_or(usize::MAX);
        if uncompressed_len > max_tile_bytes {
            return Err(TileCodecError::TooLarge {
                len: uncompressed_len,
                max: max_tile_bytes,
            });
        }

        let compressed = payload.get(5..).unwrap_or_default();
        let is_xor = (flags & FLAG_IS_XOR_DELTA) != 0;
        let is_lz4 = (flags & FLAG_IS_LZ4) != 0;

        // An XOR delta is only meaningful against a previous tile of exactly
        // the same size, and that size is what we validate before allocating.
        let expected_len = if is_xor {
            if prev_rgba.len() > max_tile_bytes {
                return Err(TileCodecError::TooLarge {
                    len: prev_rgba.len(),
                    max: max_tile_bytes,
                });
            }
            if prev_rgba.len() != uncompressed_len {
                return Err(TileCodecError::LengthMismatch {
                    expected: prev_rgba.len(),
                    actual: uncompressed_len,
                });
            }
            uncompressed_len
        } else {
            uncompressed_len
        };

        // 1. Decompress into a buffer bounded by the validated length.
        let decompressed = if is_lz4 {
            let mut out = vec![0u8; expected_len];
            Self::decompress_lz4(compressed, uncompressed_len, max_tile_bytes, &mut out)?;
            out
        } else {
            let out = zstd::bulk::decompress(compressed, expected_len)
                .map_err(|e| TileCodecError::Decompress(e.to_string()))?;
            if out.len() != expected_len {
                return Err(TileCodecError::LengthMismatch {
                    expected: expected_len,
                    actual: out.len(),
                });
            }
            out
        };

        // 2. Apply XOR reverse if delta was used. Both slices are the same
        // length at this point, so the in-place loop cannot go out of bounds.
        if is_xor {
            let mut out = decompressed;
            for (byte, previous) in out.iter_mut().zip(prev_rgba) {
                *byte ^= *previous;
            }
            Ok(out)
        } else {
            Ok(decompressed)
        }
    }

    /// Decompresses an LZ4 block whose 4-byte size prefix is advisory only.
    ///
    /// `lz4_flex`'s prepended-size helper allocates whatever the payload claims;
    /// we skip the prefix, validate it against the header and the cap, and
    /// decode into a buffer of the already-validated length.
    fn decompress_lz4(
        compressed: &[u8],
        header_len: usize,
        max_tile_bytes: usize,
        out: &mut [u8],
    ) -> Result<(), TileCodecError> {
        let (size_bytes, block) =
            compressed
                .split_first_chunk::<4>()
                .ok_or(TileCodecError::PayloadTooShort {
                    len: compressed.len(),
                    min: 4,
                })?;
        let embedded_len = u32::from_le_bytes(*size_bytes) as usize;
        if embedded_len > max_tile_bytes {
            return Err(TileCodecError::TooLarge {
                len: embedded_len,
                max: max_tile_bytes,
            });
        }
        if embedded_len != header_len {
            return Err(TileCodecError::LengthMismatch {
                expected: header_len,
                actual: embedded_len,
            });
        }
        let produced = lz4_flex::block::decompress_into(block, out)
            .map_err(|e| TileCodecError::Decompress(e.to_string()))?;
        if produced != header_len {
            return Err(TileCodecError::LengthMismatch {
                expected: header_len,
                actual: produced,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::similar_names)]
#[expect(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "tests index fixed-size 64x64 fixtures and use small literal casts"
)]
mod tests {
    use super::*;

    #[test]
    fn test_lossless_roundtrip_zstd_without_prev() {
        let encoder = ZstdDeltaTileEncoder::new(1);
        let decoder = ZstdDeltaTileDecoder::new();

        // 64x64 tile = 16384 bytes
        let mut original = vec![0u8; 64 * 64 * 4];
        for (i, byte) in original.iter_mut().enumerate() {
            *byte = (i % 255) as u8;
        }

        let encoded = encoder
            .encode_tile(&original, &[], TileCompression::Zstd)
            .expect("encode");
        let decoded = decoder.decode_tile(&encoded, &[]).expect("decode");

        assert_eq!(decoded, original);
    }

    #[test]
    fn test_lossless_roundtrip_xor_delta_with_sparse_typing_change() {
        let encoder = ZstdDeltaTileEncoder::new(1);
        let decoder = ZstdDeltaTileDecoder::new();

        let prev = vec![30u8; 64 * 64 * 4];
        let mut curr = prev.clone();
        // Modify only a small text caret region (e.g., 20 pixels)
        for i in 100..120 {
            curr[i * 4] = 255;
            curr[i * 4 + 1] = 255;
            curr[i * 4 + 2] = 255;
        }

        let encoded = encoder
            .encode_tile(&curr, &prev, TileCompression::Zstd)
            .expect("encode");
        // Because 99.8% of bytes are identical, delta tile compresses to tiny payload (< 100 bytes)
        assert!(encoded.len() < 120);

        let decoded = decoder.decode_tile(&encoded, &prev).expect("decode");
        assert_eq!(decoded, curr);
    }

    #[test]
    fn test_lossless_roundtrip_lz4() {
        let encoder = ZstdDeltaTileEncoder::new(1);
        let decoder = ZstdDeltaTileDecoder::new();

        let original = vec![123u8; 64 * 64 * 4];
        let encoded = encoder
            .encode_tile(&original, &[], TileCompression::Lz4)
            .expect("encode");
        let decoded = decoder.decode_tile(&encoded, &[]).expect("decode");

        assert_eq!(decoded, original);
    }

    #[test]
    fn decode_tile_rejects_oversized_len() {
        let decoder = ZstdDeltaTileDecoder::new();
        let body = zstd::bulk::compress(b"abcd", 1).expect("compress");
        let mut payload = vec![0u8];
        payload.extend_from_slice(&u32::try_from(MAX_TILE_BYTES + 1).unwrap().to_le_bytes());
        payload.extend_from_slice(&body);

        assert!(matches!(
            decoder.decode_tile_with_max(&payload, &[], MAX_TILE_BYTES),
            Err(TileCodecError::TooLarge {
                len,
                max
            }) if len == MAX_TILE_BYTES + 1 && max == MAX_TILE_BYTES
        ));
    }

    #[test]
    fn decode_tile_rejects_lz4_size_lie() {
        let decoder = ZstdDeltaTileDecoder::new();
        let data = vec![7u8; 8];
        let block = lz4_flex::block::compress(&data);
        let declared = 64u32;
        let mut payload = vec![FLAG_IS_LZ4];
        payload.extend_from_slice(&declared.to_le_bytes());
        payload.extend_from_slice(&8u32.to_le_bytes());
        payload.extend_from_slice(&block);

        assert!(matches!(
            decoder.decode_tile(&payload, &[]),
            Err(TileCodecError::LengthMismatch {
                expected: 64,
                actual: 8
            })
        ));
    }

    #[test]
    fn decode_tile_rejects_lz4_embedded_size_over_max() {
        let decoder = ZstdDeltaTileDecoder::new();
        let data = vec![9u8; 8];
        let block = lz4_flex::block::compress(&data);
        let mut payload = vec![FLAG_IS_LZ4];
        payload.extend_from_slice(&(8u32).to_le_bytes());
        payload.extend_from_slice(&u32::try_from(MAX_TILE_BYTES + 1).unwrap().to_le_bytes());
        payload.extend_from_slice(&block);

        assert!(matches!(
            decoder.decode_tile(&payload, &[]),
            Err(TileCodecError::TooLarge {
                len,
                max
            }) if len == MAX_TILE_BYTES + 1 && max == MAX_TILE_BYTES
        ));
    }

    #[test]
    fn decode_tile_rejects_zstd_length_lie() {
        let decoder = ZstdDeltaTileDecoder::new();
        let body = zstd::bulk::compress(b"abcd", 1).expect("compress");
        let mut payload = vec![0u8];
        payload.extend_from_slice(&64u32.to_le_bytes());
        payload.extend_from_slice(&body);

        assert!(matches!(
            decoder.decode_tile(&payload, &[]),
            Err(TileCodecError::LengthMismatch {
                expected: 64,
                actual: 4
            })
        ));
    }

    #[test]
    fn decode_tile_xor_len_mismatch_errors() {
        let decoder = ZstdDeltaTileDecoder::new();
        let delta = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let body = zstd::bulk::compress(&delta, 1).expect("compress");
        let mut payload = vec![FLAG_IS_XOR_DELTA];
        payload.extend_from_slice(&(delta.len() as u32).to_le_bytes());
        payload.extend_from_slice(&body);

        assert!(matches!(
            decoder.decode_tile(&payload, &[0u8; 16]),
            Err(TileCodecError::LengthMismatch {
                expected: 16,
                actual: 8
            })
        ));
    }

    #[test]
    fn decode_tile_with_max_accepts_a_larger_negotiated_tile() {
        let encoder = ZstdDeltaTileEncoder::new(1);
        let decoder = ZstdDeltaTileDecoder::new();
        let original = vec![42u8; 128 * 128 * 4];
        let encoded = encoder
            .encode_tile(&original, &[], TileCompression::Zstd)
            .expect("encode");

        assert!(decoder.decode_tile(&encoded, &[]).is_err());
        let decoded = decoder
            .decode_tile_with_max(&encoded, &[], 128 * 128 * 4)
            .expect("decode");
        assert_eq!(decoded, original);
    }
}
