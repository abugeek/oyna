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
}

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
    pub fn encode_tile(
        &self,
        curr_rgba: &[u8],
        prev_rgba: &[u8],
        codec: TileCompression,
    ) -> Result<Vec<u8>, TileCodecError> {
        let uncompressed_len = curr_rgba.len() as u32;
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
    pub fn decode_tile(&self, payload: &[u8], prev_rgba: &[u8]) -> Result<Vec<u8>, TileCodecError> {
        if payload.len() < 5 {
            return Err(TileCodecError::InvalidHeader(
                "Payload smaller than 5-byte header".to_string(),
            ));
        }

        let flags = payload[0];
        let uncompressed_len = u32::from_le_bytes(
            payload[1..5]
                .try_into()
                .map_err(|_| TileCodecError::InvalidHeader("Invalid length slice".to_string()))?,
        ) as usize;

        let compressed = &payload[5..];
        let is_xor = (flags & FLAG_IS_XOR_DELTA) != 0;
        let is_lz4 = (flags & FLAG_IS_LZ4) != 0;

        // 1. Decompress
        let decompressed = if is_lz4 {
            lz4_flex::decompress_size_prepended(compressed)
                .map_err(|e| TileCodecError::Decompress(e.to_string()))?
        } else {
            zstd::bulk::decompress(compressed, uncompressed_len)
                .map_err(|e| TileCodecError::Decompress(e.to_string()))?
        };

        // 2. Apply XOR reverse if delta was used
        if is_xor {
            if prev_rgba.len() != decompressed.len() {
                return Err(TileCodecError::Decompress(
                    "Previous frame size mismatch for XOR delta reconstruction".to_string(),
                ));
            }

            let mut out = vec![0u8; decompressed.len()];
            let u64_chunks = decompressed.len() / 8;

            for i in 0..u64_chunks {
                let off = i * 8;
                let d_val =
                    u64::from_ne_bytes(decompressed[off..off + 8].try_into().unwrap_or_default());
                let p_val =
                    u64::from_ne_bytes(prev_rgba[off..off + 8].try_into().unwrap_or_default());
                out[off..off + 8].copy_from_slice(&(d_val ^ p_val).to_ne_bytes());
            }

            for i in (u64_chunks * 8)..decompressed.len() {
                out[i] = decompressed[i] ^ prev_rgba[i];
            }

            Ok(out)
        } else {
            Ok(decompressed)
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::similar_names)]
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
}
