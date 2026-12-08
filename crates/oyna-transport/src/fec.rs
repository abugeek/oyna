//! Reed-Solomon erasure coding for one media group.
//!
//! A group is `K` data shards plus `M` parity shards. The sender's data shards
//! are fragments of one access unit; the receiver only needs any `K` shards to
//! reconstruct all data shards.

use reed_solomon_erasure::galois_8::ReedSolomon;
use thiserror::Error;

/// Number of data and parity shards in a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FecConfig {
    /// Data shards per group.
    pub data_shards: u8,
    /// Parity shards per group.
    pub parity_shards: u8,
}

impl FecConfig {
    /// Creates and validates a group shape.
    ///
    /// # Errors
    ///
    /// Returns an error when either count is zero or the total exceeds the
    /// GF(2^8) limit of 255 shards.
    pub fn new(data_shards: u8, parity_shards: u8) -> Result<Self, FecError> {
        let config = Self {
            data_shards,
            parity_shards,
        };
        config.validate()?;
        Ok(config)
    }

    /// Validates this group shape.
    ///
    /// # Errors
    ///
    /// Returns an error when either count is zero or the total exceeds 255.
    pub fn validate(self) -> Result<(), FecError> {
        if self.data_shards == 0 {
            return Err(FecError::InvalidConfig("data_shards is zero"));
        }
        if self.parity_shards == 0 {
            return Err(FecError::InvalidConfig("parity_shards is zero"));
        }
        if u16::from(self.data_shards) + u16::from(self.parity_shards) > 255 {
            return Err(FecError::InvalidConfig(
                "data_shards + parity_shards exceeds 255",
            ));
        }
        Ok(())
    }

    /// Total shards in the group.
    #[must_use]
    pub const fn total_shards(self) -> usize {
        self.data_shards as usize + self.parity_shards as usize
    }
}

impl Default for FecConfig {
    fn default() -> Self {
        Self {
            data_shards: 10,
            parity_shards: 2,
        }
    }
}

/// Encodes parity for a group of data shards.
#[derive(Debug, Clone)]
pub struct FecEncoder {
    config: FecConfig,
    codec: ReedSolomon,
}

impl FecEncoder {
    /// Creates an encoder for `config`.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid group shape or if the underlying codec
    /// rejects it.
    pub fn new(config: FecConfig) -> Result<Self, FecError> {
        config.validate()?;
        let codec = ReedSolomon::new(
            usize::from(config.data_shards),
            usize::from(config.parity_shards),
        )?;
        Ok(Self { config, codec })
    }

    /// Returns the configured data-shard count.
    #[must_use]
    pub const fn data_shards(&self) -> u8 {
        self.config.data_shards
    }

    /// Returns the configured parity-shard count.
    #[must_use]
    pub const fn parity_shards(&self) -> u8 {
        self.config.parity_shards
    }

    /// Computes `M` parity shards for exactly `K` data shards.
    ///
    /// Shards are zero-padded to the longest shard before encoding. The caller
    /// keeps the original data shards for transmission and sends the returned
    /// parity shards with the same padded length.
    ///
    /// # Errors
    ///
    /// Returns an error for the wrong shard count, an empty group, or a codec
    /// failure.
    pub fn parity(&self, data: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, FecError> {
        if data.len() != usize::from(self.config.data_shards) {
            return Err(FecError::WrongDataShardCount {
                expected: usize::from(self.config.data_shards),
                actual: data.len(),
            });
        }

        let mut shards = data.to_vec();
        shards.extend((0..self.config.parity_shards).map(|_| Vec::new()));
        self.encode_shards(&mut shards)?;
        Ok(shards.split_off(usize::from(self.config.data_shards)))
    }

    /// Encodes parity in place into a caller-owned `K + M` shard buffer.
    ///
    /// The first `K` entries hold data and the last `M` are overwritten with
    /// parity. Every shard is zero-padded to the longest one, exactly like
    /// [`Self::parity`]. Reusing the same buffer across groups avoids per-group
    /// shard allocations.
    ///
    /// # Errors
    ///
    /// Returns an error for the wrong shard count, an empty group, or a codec
    /// failure.
    pub fn encode_shards(&self, shards: &mut [Vec<u8>]) -> Result<(), FecError> {
        if shards.len() != self.config.total_shards() {
            return Err(FecError::WrongShardCount {
                expected: self.config.total_shards(),
                actual: shards.len(),
            });
        }

        let shard_len = shards.iter().map(Vec::len).max().unwrap_or(0);
        if shard_len == 0 {
            return Err(FecError::EmptyShard);
        }
        for shard in shards.iter_mut() {
            shard.resize(shard_len, 0);
        }

        self.codec.encode(shards)?;
        Ok(())
    }

    /// Encodes `M` parity shards directly from `K` borrowed data slices.
    ///
    /// Every data slice and parity buffer must share the same non-zero length.
    /// Because data slices are borrowed directly from the caller's frame
    /// buffer, full groups require zero data-shard copies or zeroing.
    ///
    /// # Errors
    ///
    /// Returns an error for mismatched shard counts, an empty shard, or a
    /// codec failure.
    pub fn encode_sep(&self, data: &[&[u8]], parity: &mut [Vec<u8>]) -> Result<(), FecError> {
        if data.len() != usize::from(self.config.data_shards) {
            return Err(FecError::WrongDataShardCount {
                expected: usize::from(self.config.data_shards),
                actual: data.len(),
            });
        }
        if parity.len() != usize::from(self.config.parity_shards) {
            return Err(FecError::WrongShardCount {
                expected: self.config.total_shards(),
                actual: data.len() + parity.len(),
            });
        }
        let shard_len = data.first().map_or(0, |s| s.len());
        if shard_len == 0 {
            return Err(FecError::EmptyShard);
        }
        let mut parity_slices: Vec<&mut [u8]> = Vec::with_capacity(parity.len());
        for buf in parity.iter_mut() {
            if buf.len() != shard_len {
                buf.resize(shard_len, 0);
            }
            parity_slices.push(buf.as_mut_slice());
        }
        self.codec.encode_sep(data, &mut parity_slices)?;
        Ok(())
    }
}

/// Reconstructs missing data shards from any `K` shards.
#[derive(Debug, Clone)]
pub struct FecDecoder {
    config: FecConfig,
    codec: ReedSolomon,
}

impl FecDecoder {
    /// Creates a decoder for `config`.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid group shape or if the underlying codec
    /// rejects it.
    pub fn new(config: FecConfig) -> Result<Self, FecError> {
        config.validate()?;
        let codec = ReedSolomon::new(
            usize::from(config.data_shards),
            usize::from(config.parity_shards),
        )?;
        Ok(Self { config, codec })
    }

    /// Reconstructs missing data shards in place.
    ///
    /// `shards` must contain exactly `K + M` entries: the first `K` are data
    /// shards and the rest are parity. Present shards are zero-padded to a
    /// common length; on success, every data entry is populated with that
    /// padded length. The caller trims the reconstructed access unit to the
    /// frame size carried in every packet.
    ///
    /// # Errors
    ///
    /// Returns an error for the wrong slice length, fewer than `K` present
    /// shards, an empty group, or a codec failure.
    pub fn reconstruct_data(&self, shards: &mut [Option<Vec<u8>>]) -> Result<(), FecError> {
        if shards.len() != self.config.total_shards() {
            return Err(FecError::WrongShardCount {
                expected: self.config.total_shards(),
                actual: shards.len(),
            });
        }

        let present = shards.iter().filter(|shard| shard.is_some()).count();
        if present < usize::from(self.config.data_shards) {
            return Err(FecError::NotEnoughShards {
                present,
                required: usize::from(self.config.data_shards),
            });
        }

        let shard_len = shards.iter().flatten().map(Vec::len).max().unwrap_or(0);
        if shard_len == 0 {
            return Err(FecError::EmptyShard);
        }

        for shard in shards.iter_mut().flatten() {
            shard.resize(shard_len, 0);
        }

        self.codec.reconstruct_data(shards)?;

        let data_count = usize::from(self.config.data_shards);
        if shards.iter().take(data_count).any(Option::is_none) {
            return Err(FecError::MissingDataAfterDecode);
        }
        Ok(())
    }
}

/// FEC configuration, shard, and reconstruction errors.
#[derive(Debug, Error)]
pub enum FecError {
    #[error("invalid FEC configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("expected {expected} data shards, got {actual}")]
    WrongDataShardCount { expected: usize, actual: usize },
    #[error("expected {expected} shards, got {actual}")]
    WrongShardCount { expected: usize, actual: usize },
    #[error("not enough shards to reconstruct: {present} present, {required} required")]
    NotEnoughShards { present: usize, required: usize },
    #[error("empty FEC shard")]
    EmptyShard,
    #[error("reconstruction returned no data shard")]
    MissingDataAfterDecode,
    #[error("reed-solomon error: {0}")]
    Codec(#[from] reed_solomon_erasure::Error),
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;

    fn data() -> Vec<Vec<u8>> {
        vec![
            vec![0, 1, 2, 3],
            vec![4, 5, 6, 7],
            vec![8, 9, 10],
            vec![11, 12, 13, 14],
        ]
    }

    #[test]
    fn reconstructs_two_missing_data_shards() {
        let config = FecConfig::new(4, 2).unwrap();
        let encoder = FecEncoder::new(config).unwrap();
        let decoder = FecDecoder::new(config).unwrap();
        let original = data();
        let parity = encoder.parity(&original).unwrap();

        let mut shards: Vec<Option<Vec<u8>>> = original
            .iter()
            .cloned()
            .map(Some)
            .chain(parity.into_iter().map(Some))
            .collect();
        shards[0] = None;
        shards[2] = None;
        decoder.reconstruct_data(&mut shards).unwrap();

        for (index, expected) in original.iter().enumerate() {
            let actual = shards[index].as_ref().unwrap();
            assert_eq!(&actual[..expected.len()], expected.as_slice());
        }
    }

    #[test]
    fn rejects_too_few_shards() {
        let config = FecConfig::new(4, 2).unwrap();
        let decoder = FecDecoder::new(config).unwrap();
        let mut shards = vec![
            Some(vec![1, 2, 3]),
            Some(vec![4, 5, 6]),
            None,
            None,
            Some(vec![7, 8, 9]),
            None,
        ];
        assert!(matches!(
            decoder.reconstruct_data(&mut shards),
            Err(FecError::NotEnoughShards {
                present: 3,
                required: 4
            })
        ));
    }

    #[test]
    fn encode_shards_matches_parity() {
        let config = FecConfig::new(4, 2).unwrap();
        let encoder = FecEncoder::new(config).unwrap();
        let original = data();
        let parity = encoder.parity(&original).unwrap();

        let mut shards = original;
        shards.extend((0..config.parity_shards).map(|_| Vec::new()));
        encoder.encode_shards(&mut shards).unwrap();

        assert_eq!(
            &shards[usize::from(config.data_shards)..],
            parity.as_slice()
        );
    }

    #[test]
    fn rejects_invalid_config() {
        assert!(FecConfig::new(0, 2).is_err());
        assert!(FecConfig::new(10, 0).is_err());
        assert!(FecConfig::new(250, 10).is_err());
    }
}
