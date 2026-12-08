//! Bounded retransmit cache for NACK responses.
//!
//! The sender keeps recently sent media datagrams long enough to answer a NACK
//! without retaining an unbounded history. A retransmission is a byte-for-byte
//! copy with the `RETRANSMIT` flag set; the receiver already keys shards by
//! frame, group, and index, so sequence reuse is harmless.

use std::collections::{HashMap, VecDeque};

use thiserror::Error;

use crate::nack::NackRequest;
use crate::packet::{PacketError, PacketFlags, PacketHeader, PacketType};

#[derive(Debug)]
struct CachedFrame {
    packets: HashMap<(u16, u8), Vec<u8>>,
    bytes: usize,
    generation: u64,
}

/// A bounded cache of recently sent OYN2 media datagrams.
#[derive(Debug)]
pub struct RetransmitCache {
    max_bytes: usize,
    max_frames: usize,
    bytes: usize,
    next_generation: u64,
    frames: HashMap<u32, CachedFrame>,
    /// Amortized O(1) LRU eviction queue of `(frame_id, generation)` entries.
    eviction_order: VecDeque<(u32, u64)>,
}

impl RetransmitCache {
    /// Creates a cache with byte and frame-count limits.
    ///
    /// # Errors
    ///
    /// Returns an error when either limit is zero.
    pub fn new(max_bytes: usize, max_frames: usize) -> Result<Self, RetransmitError> {
        if max_bytes == 0 {
            return Err(RetransmitError::InvalidConfig("byte limit is zero"));
        }
        if max_frames == 0 {
            return Err(RetransmitError::InvalidConfig("frame limit is zero"));
        }
        Ok(Self {
            max_bytes,
            max_frames,
            bytes: 0,
            next_generation: 0,
            frames: HashMap::new(),
            eviction_order: VecDeque::new(),
        })
    }

    /// Inserts one already-framed media datagram.
    ///
    /// # Errors
    ///
    /// Returns an error for a malformed packet or a non-media packet type.
    pub fn insert_datagram(&mut self, datagram: &[u8]) -> Result<(), RetransmitError> {
        self.insert_datagram_inner(datagram)?;
        self.evict();
        Ok(())
    }

    fn insert_datagram_inner(&mut self, datagram: &[u8]) -> Result<(), RetransmitError> {
        let (header, _) = PacketHeader::parse(datagram)?;
        if !header.packet_type.is_media() {
            return Err(RetransmitError::NotMedia(header.packet_type));
        }

        let is_new_frame = !self.frames.contains_key(&header.frame_id);
        let generation = if is_new_frame {
            self.next_generation = self.next_generation.wrapping_add(1);
            self.next_generation
        } else {
            0
        };

        let frame = self
            .frames
            .entry(header.frame_id)
            .or_insert_with(|| CachedFrame {
                packets: HashMap::new(),
                bytes: 0,
                generation,
            });
        if is_new_frame {
            self.eviction_order.push_back((header.frame_id, generation));
        }

        let key = (header.fec_group_id, header.fec_index);
        if let Some(previous) = frame.packets.insert(key, datagram.to_vec()) {
            frame.bytes = frame.bytes.saturating_sub(previous.len());
            self.bytes = self.bytes.saturating_sub(previous.len());
        }
        frame.bytes = frame.bytes.saturating_add(datagram.len());
        self.bytes = self.bytes.saturating_add(datagram.len());
        Ok(())
    }

    /// Inserts a batch of media datagrams, running eviction once at the end.
    ///
    /// # Errors
    ///
    /// Propagates the first insertion error.
    pub fn insert_batch(&mut self, datagrams: &[Vec<u8>]) -> Result<(), RetransmitError> {
        for datagram in datagrams {
            self.insert_datagram_inner(datagram)?;
        }
        self.evict();
        Ok(())
    }

    /// Returns cached datagrams for a NACK request, with `RETRANSMIT` set.
    ///
    /// Missing shards are omitted. The caller should re-run the normal pacer
    /// before sending the returned datagrams.
    ///
    /// A whole-frame request ([`NackRequest::is_whole_frame`]) returns every
    /// cached data shard of the frame in fragment order; parity is omitted
    /// because the data alone completes every group.
    #[must_use]
    pub fn retransmit(&self, request: &NackRequest) -> Vec<Vec<u8>> {
        let Some(frame) = self.frames.get(&request.frame_id) else {
            return Vec::new();
        };

        let selected: Vec<&Vec<u8>> = if request.is_whole_frame() {
            let mut data: Vec<(&(u16, u8), &Vec<u8>)> = frame
                .packets
                .iter()
                .filter(|(_, datagram)| {
                    datagram
                        .get(5)
                        .is_some_and(|flags| flags & PacketFlags::FEC_PARITY == 0)
                })
                .collect();
            data.sort_by_key(|(key, _)| **key);
            data.into_iter().map(|(_, datagram)| datagram).collect()
        } else {
            request
                .indices
                .iter()
                .filter_map(|index| frame.packets.get(&(request.fec_group_id, *index)))
                .collect()
        };
        selected
            .into_iter()
            .map(|datagram| {
                let mut copy = datagram.clone();
                if let Some(flags) = copy.get_mut(5) {
                    *flags |= PacketFlags::RETRANSMIT;
                }
                copy
            })
            .collect()
    }

    /// Number of bytes currently retained.
    #[must_use]
    pub const fn bytes(&self) -> usize {
        self.bytes
    }

    /// Number of frames currently retained.
    #[must_use]
    pub fn frames(&self) -> usize {
        self.frames.len()
    }

    fn evict(&mut self) {
        while self.frames.len() > self.max_frames || self.bytes > self.max_bytes {
            let Some((oldest_id, generation)) = self.eviction_order.pop_front() else {
                break;
            };
            let matches = self
                .frames
                .get(&oldest_id)
                .is_some_and(|frame| frame.generation == generation);
            if !matches {
                continue;
            }
            if let Some(frame) = self.frames.remove(&oldest_id) {
                self.bytes = self.bytes.saturating_sub(frame.bytes);
            }
        }
    }
}

/// Retransmit cache errors.
#[derive(Debug, Error)]
pub enum RetransmitError {
    #[error("packet error: {0}")]
    Packet(#[from] PacketError),
    #[error("packet type {0:?} is not media")]
    NotMedia(PacketType),
    #[error("invalid retransmit cache configuration: {0}")]
    InvalidConfig(&'static str),
}

#[cfg(test)]
#[expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
mod tests {
    use super::*;
    use crate::fec::FecConfig;
    use crate::fragment::{Fragmenter, FrameRef};
    use crate::packet::HEADER_SIZE;

    fn packets() -> Vec<Vec<u8>> {
        let mut fragmenter =
            Fragmenter::new(1, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        fragmenter
            .fragment(FrameRef {
                frame_id: 9,
                pts_us: 77,
                keyframe: true,
                data: &(0..37).collect::<Vec<u8>>(),
                input_seq: None,
            })
            .unwrap()
    }

    #[test]
    fn returns_cached_shards_with_retransmit_flag() {
        let packets = packets();
        let mut cache = RetransmitCache::new(64 * 1024, 4).unwrap();
        cache.insert_batch(&packets).unwrap();

        let request = NackRequest {
            frame_id: 9,
            pts_us: 77,
            fec_group_id: 0,
            indices: vec![1, 3],
        };
        let response = cache.retransmit(&request);
        assert_eq!(response.len(), 2);

        let original = &packets[1];
        let (original_header, original_payload) = PacketHeader::parse(original).unwrap();
        let (retransmit_header, retransmit_payload) = PacketHeader::parse(&response[0]).unwrap();
        assert!(retransmit_header.is_retransmit());
        assert_eq!(retransmit_header.fec_index, original_header.fec_index);
        assert_eq!(retransmit_payload, original_payload);
    }

    #[test]
    fn whole_frame_request_returns_every_data_shard_in_order() {
        let packets = packets();
        let mut cache = RetransmitCache::new(64 * 1024, 4).unwrap();
        cache.insert_batch(&packets).unwrap();

        let response = cache.retransmit(&NackRequest::whole_frame(9, 77));
        let headers: Vec<PacketHeader> = response
            .iter()
            .map(|datagram| PacketHeader::parse(datagram).unwrap().0)
            .collect();
        let data_packets = packets
            .iter()
            .filter(|datagram| {
                PacketHeader::parse(datagram).unwrap().0.packet_type == PacketType::Video
            })
            .count();
        assert_eq!(headers.len(), data_packets);
        assert!(
            headers
                .iter()
                .all(|header| header.packet_type == PacketType::Video)
        );
        assert!(headers.iter().all(|header| header.is_retransmit()));
        let fragments: Vec<u16> = headers.iter().map(|header| header.fragment_index).collect();
        let mut sorted = fragments.clone();
        sorted.sort_unstable();
        assert_eq!(fragments, sorted);
        assert_eq!(
            cache.retransmit(&NackRequest::whole_frame(10, 0)),
            Vec::<Vec<u8>>::new()
        );
    }

    #[test]
    fn evicts_old_frames_by_count() {
        let mut cache = RetransmitCache::new(64 * 1024, 1).unwrap();
        cache.insert_batch(&packets()).unwrap();
        assert_eq!(cache.frames(), 1);

        let mut fragmenter =
            Fragmenter::new(1, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        let newer = fragmenter
            .fragment(FrameRef {
                frame_id: 10,
                pts_us: 88,
                keyframe: false,
                data: &[1, 2, 3],
                input_seq: None,
            })
            .unwrap();
        cache.insert_batch(&newer).unwrap();

        assert_eq!(cache.frames(), 1);
        assert_eq!(
            cache.retransmit(&NackRequest {
                frame_id: 9,
                pts_us: 77,
                fec_group_id: 0,
                indices: vec![0],
            }),
            Vec::<Vec<u8>>::new()
        );
        assert_eq!(
            cache
                .retransmit(&NackRequest {
                    frame_id: 10,
                    pts_us: 88,
                    fec_group_id: 0,
                    indices: vec![0],
                })
                .len(),
            1
        );
    }

    #[test]
    fn rejects_non_media_and_bad_limits() {
        assert!(RetransmitCache::new(0, 1).is_err());
        assert!(RetransmitCache::new(1, 0).is_err());

        let mut cache = RetransmitCache::new(1024, 1).unwrap();
        let header = PacketHeader {
            packet_type: PacketType::Ping,
            flags: 0,
            session_id: 1,
            sequence: 1,
            frame_id: 0,
            pts_us: 0,
            frame_size: 0,
            fragment_index: 0,
            fragment_count: 0,
            fec_group_id: 0,
            fec_index: 0,
            fec_data_count: 0,
            fec_parity_count: 0,
            payload_len: 0,
            frame_checksum: 0,
            send_time_us: None,
            input_seq: None,
        };
        let datagram = header.encode(&[]).unwrap();
        assert!(matches!(
            cache.insert_datagram(&datagram),
            Err(RetransmitError::NotMedia(PacketType::Ping))
        ));
    }

    #[test]
    fn high_volume_batch_insertion_enforces_bounds_in_amortized_constant_time() {
        let mut fragmenter =
            Fragmenter::new(1, HEADER_SIZE + 64, FecConfig::new(10, 2).unwrap()).unwrap();
        let mut cache = RetransmitCache::new(64 * 1024, 16).unwrap();
        let payload = vec![0x5Au8; 64 * 25];
        for frame_id in 1u32..=120 {
            let batch = fragmenter
                .fragment(FrameRef {
                    frame_id,
                    pts_us: frame_id * 8_333,
                    keyframe: frame_id % 60 == 1,
                    data: &payload,
                    input_seq: None,
                })
                .unwrap();
            cache.insert_batch(&batch).unwrap();
            assert!(cache.frames() <= 16);
            assert!(cache.bytes() <= 64 * 1024);
        }
        // Most recent frame must be retrievable; oldest frames must be evicted.
        assert_eq!(
            cache
                .retransmit(&NackRequest {
                    frame_id: 1,
                    pts_us: 0,
                    fec_group_id: 0,
                    indices: vec![0],
                })
                .len(),
            0
        );
        assert_ne!(
            cache
                .retransmit(&NackRequest {
                    frame_id: 120,
                    pts_us: 0,
                    fec_group_id: crate::nack::WHOLE_FRAME_GROUP,
                    indices: Vec::new(),
                })
                .len(),
            0
        );
    }
}
