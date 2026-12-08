//! Fragments one encoded access unit into OYN2 datagrams with per-frame FEC.
//!
//! FEC groups never cross a frame boundary. Every packet carries the frame
//! size, fragment bounds, and its group's `K`/`M`, so a partial tail group is
//! still self-describing.

use std::collections::HashMap;
use std::collections::hash_map::Entry;

use thiserror::Error;

use crate::fec::{FecConfig, FecEncoder, FecError};
use crate::packet::{
    HEADER_SIZE, MAX_FRAME_SIZE, PacketFlags, PacketHeader, PacketType, frame_checksum,
};

/// One encoded access unit to fragment.
#[derive(Debug, Clone, Copy)]
pub struct FrameRef<'a> {
    /// Monotonic frame identifier.
    pub frame_id: u32,
    /// Relative presentation timestamp in microseconds.
    pub pts_us: u32,
    /// Whether this access unit starts with in-band parameter sets.
    pub keyframe: bool,
    /// Encoded Annex-B access unit.
    pub data: &'a [u8],
    /// The highest input sequence the host had applied when this frame was
    /// captured, or `None` when the host is not tagging (Phase 3 plan 14 M7).
    pub input_seq: Option<u32>,
}

/// Produces OYN2 datagrams for one sender session.
#[derive(Debug, Clone)]
pub struct Fragmenter {
    session_id: u32,
    payload_size: usize,
    config: FecConfig,
    next_sequence: u32,
    next_group_id: u16,
    /// Reed-Solomon encoders reused per `(k, m)` group shape.
    encoders: HashMap<(u8, u8), FecEncoder>,
    /// `M` parity buffers reused across groups (data shards are borrowed
    /// directly from the frame buffer via `encode_sep`).
    parity_buffers: Vec<Vec<u8>>,
    /// Reusable zero-padded buffer for at most one short trailing data shard.
    tail_pad: Vec<u8>,
    enable_send_time: bool,
}

impl Fragmenter {
    /// Creates a fragmenter.
    ///
    /// `max_datagram_size` includes the 44-byte OYN2 header. The default
    /// production value is [`crate::packet::MAX_DATAGRAM_SIZE`].
    ///
    /// # Errors
    ///
    /// Returns an error when the datagram budget cannot hold a header plus a
    /// payload, exceeds the 16-bit payload field, or uses an invalid FEC shape.
    pub fn new(
        session_id: u32,
        max_datagram_size: usize,
        config: FecConfig,
    ) -> Result<Self, FragmentError> {
        if max_datagram_size <= HEADER_SIZE {
            return Err(FragmentError::DatagramTooSmall(max_datagram_size));
        }
        let payload_size = max_datagram_size - HEADER_SIZE;
        if payload_size > usize::from(u16::MAX) {
            return Err(FragmentError::PayloadTooLarge(payload_size));
        }
        config.validate()?;

        Ok(Self {
            session_id,
            payload_size,
            config,
            next_sequence: 0,
            next_group_id: 0,
            encoders: HashMap::new(),
            parity_buffers: Vec::new(),
            tail_pad: Vec::new(),
            enable_send_time: false,
        })
    }

    /// Returns the number of encoded bytes carried by each full fragment.
    #[must_use]
    pub const fn payload_size(&self) -> usize {
        self.payload_size
    }

    /// Parity shards per group for subsequent frames.
    #[must_use]
    pub const fn parity_shards(&self) -> u8 {
        self.config.parity_shards
    }

    /// Enables or disables stamping departure timestamps on media packets (OYN2).
    pub fn enable_send_time(&mut self, enable: bool) {
        if self.enable_send_time == enable {
            return;
        }
        if enable {
            if self.payload_size > 4 {
                self.payload_size -= 4;
                self.enable_send_time = true;
            }
        } else {
            self.payload_size = self.payload_size.saturating_add(4);
            self.enable_send_time = false;
        }
    }

    /// Changes the parity shard count for subsequent frames.
    ///
    /// The data-shard count and sequence/group counters are preserved. Live
    /// adaptation uses this after a receiver report changes the FEC target.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid FEC shape.
    pub fn set_parity_shards(&mut self, parity_shards: u8) -> Result<(), FragmentError> {
        let config = FecConfig::new(self.config.data_shards, parity_shards)?;
        self.config = config;
        Ok(())
    }

    /// Fragments one access unit into data and parity datagrams.
    ///
    /// # Errors
    ///
    /// Returns an error for an empty or oversized frame, too many fragments,
    /// an unrepresentable payload length, or a FEC failure.
    pub fn fragment(&mut self, frame: FrameRef<'_>) -> Result<Vec<Vec<u8>>, FragmentError> {
        if frame.data.is_empty() {
            return Err(FragmentError::EmptyFrame);
        }
        if frame.data.len() > MAX_FRAME_SIZE || frame.data.len() > u32::MAX as usize {
            return Err(FragmentError::FrameTooLarge(frame.data.len()));
        }

        // A tagged frame carries four more header bytes, so its payload budget
        // is four bytes smaller. Shrinking per frame rather than reserving the
        // space always keeps the untagged path at the full datagram size.
        let payload_size = if frame.input_seq.is_some() {
            self.payload_size.saturating_sub(4)
        } else {
            self.payload_size
        };
        if payload_size == 0 {
            return Err(FragmentError::DatagramTooSmall(self.payload_size));
        }

        let fragment_count = frame.data.len().div_ceil(payload_size);
        let fragment_count =
            u16::try_from(fragment_count).map_err(|_| FragmentError::TooManyFragments)?;
        let frame_size = u32::try_from(frame.data.len())
            .map_err(|_| FragmentError::FrameTooLarge(frame.data.len()))?;
        let checksum = frame_checksum(frame.data);

        let group_data_size = payload_size * usize::from(self.config.data_shards);
        if group_data_size == 0 {
            return Err(FragmentError::DatagramTooSmall(payload_size));
        }
        let group_count = frame.data.len().div_ceil(group_data_size);
        let estimated_packets = usize::from(fragment_count)
            .saturating_add(group_count.saturating_mul(usize::from(self.config.parity_shards)));
        let mut packets = Vec::with_capacity(estimated_packets);
        let mut fragment_base: u16 = 0;

        for group in frame.data.chunks(group_data_size) {
            let data_count = u8::try_from(group.len().div_ceil(payload_size))
                .map_err(|_| FragmentError::TooManyFragments)?;
            let parity_count = self.config.parity_shards;
            let parity_len = usize::from(parity_count);
            let shard_len = group.len().min(payload_size);
            if self.parity_buffers.len() < parity_len {
                self.parity_buffers.resize_with(parity_len, Vec::new);
            }
            let remainder = group.len() % payload_size;
            let has_short_tail = remainder != 0 && group.len() > payload_size;
            if has_short_tail {
                let tail_start = group.len() - remainder;
                self.tail_pad.clear();
                self.tail_pad
                    .extend_from_slice(group.get(tail_start..).unwrap_or_default());
                self.tail_pad.resize(shard_len, 0);
            }
            let mut data_slices: [&[u8]; 255] = [&[]; 255];
            for (index, chunk) in group.chunks(payload_size).enumerate() {
                if let Some(slot) = data_slices.get_mut(index) {
                    *slot = if chunk.len() == shard_len {
                        chunk
                    } else {
                        &self.tail_pad
                    };
                }
            }

            let encoder = match self.encoders.entry((data_count, parity_count)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    entry.insert(FecEncoder::new(FecConfig::new(data_count, parity_count)?)?)
                }
            };
            encoder.encode_sep(
                data_slices
                    .get(..usize::from(data_count))
                    .ok_or(FragmentError::TooManyFragments)?,
                self.parity_buffers
                    .get_mut(..parity_len)
                    .ok_or(FragmentError::TooManyFragments)?,
            )?;

            let group_id = self.next_group_id;
            self.next_group_id = self.next_group_id.wrapping_add(1);

            for (index, shard) in group.chunks(payload_size).enumerate() {
                let fragment_index = fragment_base
                    .checked_add(u16::try_from(index).map_err(|_| FragmentError::TooManyFragments)?)
                    .ok_or(FragmentError::TooManyFragments)?;
                let mut flags = 0u8;
                if frame.keyframe {
                    flags |= PacketFlags::KEYFRAME;
                }
                if fragment_index + 1 == fragment_count {
                    flags |= PacketFlags::LAST_FRAGMENT;
                }

                let payload_len = u16::try_from(shard.len())
                    .map_err(|_| FragmentError::PayloadTooLarge(shard.len()))?;
                let header = PacketHeader {
                    packet_type: PacketType::Video,
                    flags,
                    session_id: self.session_id,
                    sequence: self.next_sequence,
                    frame_id: frame.frame_id,
                    pts_us: frame.pts_us,
                    frame_size,
                    fragment_index,
                    fragment_count,
                    fec_group_id: group_id,
                    fec_index: u8::try_from(index).map_err(|_| FragmentError::TooManyFragments)?,
                    fec_data_count: data_count,
                    fec_parity_count: self.config.parity_shards,
                    payload_len,
                    frame_checksum: checksum,
                    send_time_us: if self.enable_send_time { Some(0) } else { None },
                    input_seq: frame.input_seq,
                };
                packets.push(header.encode(shard)?);
                self.next_sequence = self.next_sequence.wrapping_add(1);
            }

            for (index, shard) in self
                .parity_buffers
                .get(..parity_len)
                .unwrap_or_default()
                .iter()
                .enumerate()
            {
                let parity_index = usize::from(data_count) + index;
                let fec_index =
                    u8::try_from(parity_index).map_err(|_| FragmentError::TooManyFragments)?;
                let payload_len = u16::try_from(shard.len())
                    .map_err(|_| FragmentError::PayloadTooLarge(shard.len()))?;
                let header = PacketHeader {
                    packet_type: PacketType::Parity,
                    flags: if frame.keyframe {
                        PacketFlags::KEYFRAME | PacketFlags::FEC_PARITY
                    } else {
                        PacketFlags::FEC_PARITY
                    },
                    session_id: self.session_id,
                    sequence: self.next_sequence,
                    frame_id: frame.frame_id,
                    pts_us: frame.pts_us,
                    frame_size,
                    fragment_index: fragment_base,
                    fragment_count,
                    fec_group_id: group_id,
                    fec_index,
                    fec_data_count: data_count,
                    fec_parity_count: self.config.parity_shards,
                    payload_len,
                    frame_checksum: checksum,
                    send_time_us: if self.enable_send_time { Some(0) } else { None },
                    input_seq: frame.input_seq,
                };
                packets.push(header.encode(shard)?);
                self.next_sequence = self.next_sequence.wrapping_add(1);
            }

            fragment_base = fragment_base
                .checked_add(u16::from(data_count))
                .ok_or(FragmentError::TooManyFragments)?;
        }

        Ok(packets)
    }
}

/// Fragmentation errors.
#[derive(Debug, Error)]
pub enum FragmentError {
    #[error("datagram size {0} is too small for an OYN2 header")]
    DatagramTooSmall(usize),
    #[error("fragment payload {0} exceeds the 16-bit wire field")]
    PayloadTooLarge(usize),
    #[error("frame is empty")]
    EmptyFrame,
    #[error("frame is too large: {0} bytes")]
    FrameTooLarge(usize),
    #[error("frame needs more than 65535 fragments")]
    TooManyFragments,
    #[error("packet error: {0}")]
    Packet(#[from] crate::packet::PacketError),
    #[error("FEC error: {0}")]
    Fec(#[from] FecError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::PacketHeader;

    fn fragmenter() -> Fragmenter {
        Fragmenter::new(7, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap()
    }

    #[test]
    fn a_tagged_frame_stays_within_the_datagram_budget() {
        let mut fragmenter = fragmenter();
        let data = vec![0x5A; 37];
        let packets = fragmenter
            .fragment(FrameRef {
                frame_id: 1,
                pts_us: 0,
                keyframe: true,
                data: &data,
                input_seq: Some(4242),
            })
            .unwrap();

        assert_ne!(packets.len(), 0, "a tagged frame still fragments");
        for packet in &packets {
            // The tag costs four header bytes, so the payload budget shrinks by
            // four rather than the datagram growing past the MTU.
            assert!(packet.len() <= HEADER_SIZE + 8);
            let (header, _) = PacketHeader::parse(packet).unwrap();
            assert_eq!(header.input_seq, Some(4242));
        }
    }

    #[test]
    fn an_untagged_frame_carries_no_tag() {
        let mut fragmenter = fragmenter();
        let data = vec![0x5A; 37];
        let packets = fragmenter
            .fragment(FrameRef {
                frame_id: 1,
                pts_us: 0,
                keyframe: true,
                data: &data,
                input_seq: None,
            })
            .unwrap();
        for packet in &packets {
            let (header, _) = PacketHeader::parse(packet).unwrap();
            assert_eq!(header.input_seq, None);
        }
    }

    #[test]
    fn fragments_with_per_frame_groups_and_parity() {
        let mut fragmenter = fragmenter();
        let data = vec![0x5A; 37];
        let packets = fragmenter
            .fragment(FrameRef {
                frame_id: 11,
                pts_us: 900,
                keyframe: true,
                data: &data,
                input_seq: None,
            })
            .unwrap();

        assert_eq!(packets.len(), 9);
        let mut data_packets = 0;
        let mut parity_packets = 0;
        let mut last_sequence = None;
        for packet in &packets {
            let (header, payload) = PacketHeader::parse(packet).unwrap();
            assert_eq!(header.session_id, 7);
            assert_eq!(header.frame_id, 11);
            assert_eq!(header.frame_size, 37);
            assert_eq!(header.fragment_count, 5);
            assert!(header.is_keyframe());
            if header.is_parity() {
                parity_packets += 1;
                assert_eq!(header.fec_parity_count, 2);
                assert!((1..=4).contains(&header.fec_data_count));
            } else {
                data_packets += 1;
                assert_eq!(payload.len(), usize::from(header.payload_len));
            }
            if let Some(previous) = last_sequence {
                assert_eq!(header.sequence, previous + 1);
            }
            last_sequence = Some(header.sequence);
        }
        assert_eq!(data_packets, 5);
        assert_eq!(parity_packets, 4);
    }

    #[test]
    fn tail_group_carries_its_own_k_and_m() {
        let mut fragmenter = fragmenter();
        let data = vec![0x33; 37];
        let packets = fragmenter
            .fragment(FrameRef {
                frame_id: 1,
                pts_us: 0,
                keyframe: false,
                data: &data,
                input_seq: None,
            })
            .unwrap();

        let headers: Vec<PacketHeader> = packets
            .iter()
            .map(|packet| PacketHeader::parse(packet).unwrap().0)
            .collect();
        let tail_data = headers
            .iter()
            .find(|header| header.fragment_index == 4 && !header.is_parity())
            .unwrap();
        assert_eq!(tail_data.fec_data_count, 1);
        assert_eq!(tail_data.fec_parity_count, 2);

        let tail_parity = headers
            .iter()
            .find(|header| header.is_parity() && header.fec_data_count == 1)
            .unwrap();
        assert!(tail_parity.is_parity());
        assert_eq!(tail_parity.fec_parity_count, 2);
        assert_eq!(tail_parity.fec_index, 1);
    }

    #[test]
    fn encodes_two_different_frames_back_to_back_and_both_decode() {
        use crate::reassembler::{FrameAssembler, Ingest};

        let mut fragmenter = fragmenter();
        let first = vec![0x11; 300];
        let second = vec![0x22; 200];
        let mut assembler = FrameAssembler::new(7);
        let mut completed = Vec::new();

        for (frame_id, data) in [(1, &first), (2, &second)] {
            let packets = fragmenter
                .fragment(FrameRef {
                    frame_id,
                    pts_us: frame_id * 1000,
                    keyframe: true,
                    data,
                    input_seq: None,
                })
                .unwrap();
            for packet in packets {
                if let Ingest::Frame(frame) = assembler.ingest_datagram(&packet).unwrap() {
                    completed.push(frame.data);
                }
            }
        }

        assert_eq!(completed, vec![first, second]);
    }

    #[test]
    fn rejects_empty_frame() {
        let mut fragmenter = fragmenter();
        assert!(matches!(
            fragmenter.fragment(FrameRef {
                frame_id: 0,
                pts_us: 0,
                keyframe: false,
                data: &[],
                input_seq: None,
            }),
            Err(FragmentError::EmptyFrame)
        ));
    }
}
