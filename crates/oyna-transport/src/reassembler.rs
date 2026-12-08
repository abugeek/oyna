//! Reassembles OYN2 datagrams into encoded access units.
//!
//! Recovery is FEC-first: as soon as a group has any `K` shards, this module
//! reconstructs its missing data shards and only then considers a NACK. The
//! state machine does not wait for a missing tail packet to learn the group
//! shape.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use thiserror::Error;

use crate::fec::{FecConfig, FecDecoder, FecError};
use crate::nack::{NackPolicy, NackRequest};
use crate::packet::{
    HEADER_SIZE, MAX_FRAME_SIZE, PacketError, PacketHeader, PacketType, frame_checksum,
};

/// A fully assembled access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedFrame {
    /// Monotonic frame identifier from the host.
    pub frame_id: u32,
    /// Relative presentation timestamp in microseconds.
    pub pts_us: u32,
    /// Whether the access unit starts with in-band parameter sets.
    pub keyframe: bool,
    /// Annex-B access unit, exactly `frame_size` bytes.
    pub data: Vec<u8>,
    /// The highest input sequence the host had applied when this frame was
    /// captured, or `None` when the host is not tagging (Phase 3 plan 14 M7).
    pub input_seq: Option<u32>,
}

/// Result of ingesting one datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ingest {
    /// The datagram was not media for this session.
    Ignored,
    /// The datagram duplicated a shard already held.
    Duplicate,
    /// More fragments or parity are needed.
    Incomplete,
    /// The frame is complete and ready for the decoder.
    Frame(CompletedFrame),
}

#[derive(Debug)]
struct GroupState {
    base_fragment_index: u16,
    data_count: u8,
    parity_count: u8,
    data_indices: BTreeSet<u8>,
    parity: BTreeMap<u8, Vec<u8>>,
    complete: bool,
    last_packet_at: Instant,
    last_nack_at: Option<Instant>,
    nack_requests: u8,
}

#[derive(Debug)]
struct FrameState {
    frame_id: u32,
    frame_size: usize,
    pts_us: u32,
    keyframe: bool,
    checksum: u32,
    input_seq: Option<u32>,
    fragment_count: u16,
    data: BTreeMap<u16, Vec<u8>>,
    groups: HashMap<u16, GroupState>,
    updated_at: Instant,
    last_nack_at: Option<Instant>,
    nack_requests: u8,
}

/// A frame id skipped by the sender's sequence that has not produced a single
/// datagram yet.
#[derive(Debug, Clone, Copy)]
struct MissingFrame {
    noticed_at: Instant,
    last_nack_at: Option<Instant>,
    requests: u8,
}

/// Largest frame-id jump treated as loss rather than a sender restart.
const MAX_TRACKED_GAP: u32 = 64;
/// How long an unseen frame stays eligible for a whole-frame NACK.
const MISSING_FRAME_TTL: Duration = Duration::from_millis(500);
/// Upper bound on cached `(k, m)` Reed-Solomon decoders to prevent an
/// adversarial peer from triggering up to 32,385 O(k^3) matrix allocations.
const MAX_CACHED_DECODERS: usize = 32;

/// Reassembles one sender session.
#[derive(Debug)]
pub struct FrameAssembler {
    session_id: u32,
    max_frames: usize,
    max_frame_size: usize,
    frames: HashMap<u32, FrameState>,
    completed: HashSet<u32>,
    completed_order: VecDeque<u32>,
    highest_frame_id: Option<u32>,
    missing: BTreeMap<u32, MissingFrame>,
    srtt: Option<Duration>,
    srtt_updated_at: Option<Instant>,
    fec_recovered: u32,
    newly_missing: u32,
    decoders: HashMap<(u8, u8), FecDecoder>,
}

impl FrameAssembler {
    /// Creates an assembler for `session_id` with bounded per-frame state.
    #[must_use]
    pub fn new(session_id: u32) -> Self {
        Self::with_limits(session_id, 8, MAX_FRAME_SIZE)
    }

    /// Creates an assembler with explicit frame-count and frame-size limits.
    ///
    /// A zero `max_frames` is treated as one; a zero frame-size limit is
    /// treated as [`MAX_FRAME_SIZE`].
    #[must_use]
    pub fn with_limits(session_id: u32, max_frames: usize, max_frame_size: usize) -> Self {
        Self {
            session_id,
            max_frames: max_frames.max(1),
            max_frame_size: max_frame_size.max(1),
            frames: HashMap::new(),
            completed: HashSet::new(),
            completed_order: VecDeque::new(),
            highest_frame_id: None,
            missing: BTreeMap::new(),
            srtt: None,
            srtt_updated_at: None,
            fec_recovered: 0,
            newly_missing: 0,
            decoders: HashMap::new(),
        }
    }

    /// Drain the count of shards reconstructed by Reed-Solomon since the last call.
    pub fn take_fec_recovered(&mut self) -> u32 {
        let count = self.fec_recovered;
        self.fec_recovered = 0;
        count
    }

    /// Drain the count of packets that went missing since the last call.
    ///
    /// Each lost packet is counted once, when it is first noticed. A NACK is
    /// retried up to `NackPolicy::max_requests` times, and counting every retry
    /// would report the same loss four times over: measured on the rig, a link
    /// losing ~4 % of packets reported `loss_per_mille=146`, which drove the
    /// ABR to cut 1080p down to 540p.
    pub fn take_newly_missing(&mut self) -> u32 {
        let count = self.newly_missing;
        self.newly_missing = 0;
        count
    }

    /// Smoothed NACK-to-repair round-trip time, once a retransmission has
    /// answered a NACK.
    #[must_use]
    pub const fn srtt(&self) -> Option<Duration> {
        self.srtt
    }

    /// Smoothed NACK-to-repair round-trip time if observed recently (within
    /// 5 seconds). Once the link recovers to 0% loss, an old repair spike must
    /// expire instead of poisoning ABR forever.
    #[must_use]
    pub fn srtt_at(&self, now: Instant) -> Option<Duration> {
        const SRTT_MAX_AGE: Duration = Duration::from_secs(5);
        let updated = self.srtt_updated_at?;
        if now.saturating_duration_since(updated) > SRTT_MAX_AGE {
            return None;
        }
        self.srtt
    }

    fn sample_rtt(&mut self, sample: Duration, now: Instant) {
        let sample = sample.min(Duration::from_secs(1));
        self.srtt = Some(match self.srtt {
            None => sample,
            Some(current) => (current * 7 + sample) / 8,
        });
        self.srtt_updated_at = Some(now);
    }

    /// Records `frame_id` and remembers any ids it skipped over as missing.
    fn note_frame_id(&mut self, frame_id: u32, now: Instant) {
        match self.highest_frame_id {
            None => self.highest_frame_id = Some(frame_id),
            Some(highest) if is_newer(frame_id, highest) => {
                let gap = frame_id.wrapping_sub(highest);
                if gap > 1 && gap <= MAX_TRACKED_GAP {
                    for step in 1..gap {
                        let skipped = highest.wrapping_add(step);
                        if !self.completed.contains(&skipped) && !self.frames.contains_key(&skipped)
                        {
                            self.missing.entry(skipped).or_insert(MissingFrame {
                                noticed_at: now,
                                last_nack_at: None,
                                requests: 0,
                            });
                        }
                    }
                }
                self.highest_frame_id = Some(frame_id);
            }
            Some(_) => {}
        }
        while self.missing.len() > MAX_TRACKED_GAP as usize {
            self.missing.pop_first();
        }
    }

    /// Parses and ingests one datagram.
    ///
    /// # Errors
    ///
    /// Propagates framing and FEC errors.
    pub fn ingest_datagram(&mut self, datagram: &[u8]) -> Result<Ingest, ReassemblyError> {
        if datagram.len() < HEADER_SIZE {
            return Err(ReassemblyError::Packet(PacketError::TooShort(
                datagram.len(),
            )));
        }
        let (header, payload) = PacketHeader::parse(datagram)?;
        self.ingest(header, payload)
    }

    /// Ingests an already-parsed media packet.
    ///
    /// # Errors
    ///
    /// Returns an error for mismatched frame metadata, invalid group geometry,
    /// FEC failure, or a frame that cannot be assembled to its declared size.
    pub fn ingest(
        &mut self,
        header: PacketHeader,
        payload: &[u8],
    ) -> Result<Ingest, ReassemblyError> {
        if header.session_id != self.session_id || !header.packet_type.is_media() {
            return Ok(Ingest::Ignored);
        }
        if self.completed.contains(&header.frame_id) {
            return Ok(Ingest::Ignored);
        }
        let now = Instant::now();
        let was_missing = self.missing.remove(&header.frame_id);
        if let Some(missing) = was_missing
            && header.is_retransmit()
            && let Some(asked) = missing.last_nack_at
        {
            self.sample_rtt(now.saturating_duration_since(asked), now);
        }
        self.note_frame_id(header.frame_id, now);

        let frame_size = usize::try_from(header.frame_size)
            .map_err(|_| ReassemblyError::FrameTooLarge(header.frame_size))?;
        if frame_size > self.max_frame_size {
            return Err(ReassemblyError::FrameTooLarge(header.frame_size));
        }

        let base_fragment_index = if header.packet_type == PacketType::Parity {
            header.fragment_index
        } else {
            header
                .fragment_index
                .checked_sub(u16::from(header.fec_index))
                .ok_or(ReassemblyError::InvalidGroup(
                    "data index exceeds fragment index",
                ))?
        };
        let group_end = base_fragment_index
            .checked_add(u16::from(header.fec_data_count))
            .ok_or(ReassemblyError::InvalidGroup("group end overflow"))?;
        if group_end > header.fragment_count {
            return Err(ReassemblyError::InvalidGroup(
                "group extends past fragment_count",
            ));
        }

        if !self.frames.contains_key(&header.frame_id) {
            self.prune_for_new_frame();
        }

        let frame = self
            .frames
            .entry(header.frame_id)
            .or_insert_with(|| FrameState {
                frame_id: header.frame_id,
                frame_size,
                pts_us: header.pts_us,
                keyframe: header.is_keyframe(),
                checksum: header.frame_checksum,
                input_seq: header.input_seq,
                fragment_count: header.fragment_count,
                data: BTreeMap::new(),
                groups: HashMap::new(),
                updated_at: now,
                last_nack_at: was_missing.and_then(|missing| missing.last_nack_at),
                nack_requests: was_missing.map_or(0, |missing| missing.requests),
            });

        if frame.frame_size != frame_size
            || frame.pts_us != header.pts_us
            || frame.keyframe != header.is_keyframe()
            || frame.checksum != header.frame_checksum
            || frame.fragment_count != header.fragment_count
        {
            return Err(ReassemblyError::MetadataMismatch(header.frame_id));
        }
        frame.updated_at = now;
        // A retransmitted packet is re-fragmented from the sender's cache and
        // carries no tag, so adopt the first one that arrives rather than
        // treating a later `None` as a disagreement.
        if frame.input_seq.is_none() {
            frame.input_seq = header.input_seq;
        }
        let mut rtt_sample = None;
        if header.is_retransmit()
            && let Some(asked) = frame.last_nack_at
        {
            rtt_sample = Some(now.saturating_duration_since(asked));
        }

        if !frame.groups.contains_key(&header.fec_group_id)
            && frame.groups.len() >= usize::from(frame.fragment_count)
        {
            return Err(ReassemblyError::InvalidGroup(
                "too many FEC groups for frame fragment count",
            ));
        }

        let group = frame
            .groups
            .entry(header.fec_group_id)
            .or_insert_with(|| GroupState {
                base_fragment_index,
                data_count: header.fec_data_count,
                parity_count: header.fec_parity_count,
                data_indices: BTreeSet::new(),
                parity: BTreeMap::new(),
                complete: false,
                last_packet_at: now,
                last_nack_at: None,
                nack_requests: 0,
            });

        if group.base_fragment_index != base_fragment_index
            || group.data_count != header.fec_data_count
            || group.parity_count != header.fec_parity_count
        {
            return Err(ReassemblyError::InvalidGroup(
                "group metadata changed within a frame",
            ));
        }
        if header.is_retransmit()
            && let Some(asked) = group.last_nack_at
        {
            rtt_sample = Some(now.saturating_duration_since(asked));
        }
        if group.complete {
            if let Some(sample) = rtt_sample {
                self.sample_rtt(sample, now);
            }
            return Ok(Ingest::Duplicate);
        }
        group.last_packet_at = now;

        if header.packet_type == PacketType::Parity {
            if group
                .parity
                .insert(header.fec_index, payload.to_vec())
                .is_some()
            {
                return Ok(Ingest::Duplicate);
            }
        } else {
            if !group.data_indices.insert(header.fec_index) {
                return Ok(Ingest::Duplicate);
            }
            let global_index = base_fragment_index + u16::from(header.fec_index);
            frame.data.insert(global_index, payload.to_vec());
        }

        let (base, recovered) = complete_group(frame, header.fec_group_id, &mut self.decoders)?;
        self.fec_recovered = self
            .fec_recovered
            .saturating_add(u32::try_from(recovered.len()).unwrap_or(u32::MAX));
        for (index, shard) in recovered {
            frame.data.insert(base + u16::from(index), shard);
        }
        let complete = frame.data.len() == usize::from(frame.fragment_count);
        if let Some(sample) = rtt_sample {
            self.sample_rtt(sample, now);
        }

        if complete {
            let frame = self
                .frames
                .remove(&header.frame_id)
                .ok_or(ReassemblyError::MissingFrame(header.frame_id))?;
            let completed = assemble(&frame)?;
            self.remember_completed(header.frame_id);
            return Ok(Ingest::Frame(completed));
        }

        Ok(Ingest::Incomplete)
    }

    fn prune_for_new_frame(&mut self) {
        if self.frames.len() < self.max_frames {
            return;
        }
        if let Some(oldest) = self
            .frames
            .iter()
            .min_by_key(|(_, frame)| frame.updated_at)
            .map(|(id, _)| *id)
        {
            self.frames.remove(&oldest);
        }
    }

    fn remember_completed(&mut self, frame_id: u32) {
        if self.completed.insert(frame_id) {
            self.completed_order.push_back(frame_id);
        }
        while self.completed_order.len() > 512 {
            if let Some(oldest) = self.completed_order.pop_front() {
                self.completed.remove(&oldest);
            }
        }
    }

    /// Returns NACKs for groups whose recovery timer has expired.
    ///
    /// FEC runs first: any group that can already be reconstructed never
    /// appears here. A group with more missing shards than parity waits out the
    /// reorder grace; a short tail group waits out the tail grace. Each request
    /// asks only for enough data shards to reach `K`, and retries are bounded
    /// per group.
    ///
    /// Callers should still suppress a request when `now + RTT` is past the
    /// frame's playout deadline.
    pub fn nack_candidates(&mut self, now: Instant, policy: NackPolicy) -> Vec<NackRequest> {
        let mut requests = Vec::new();
        let mut newly = 0u32;
        self.missing.retain(|_, missing| {
            now.saturating_duration_since(missing.noticed_at) < MISSING_FRAME_TTL
        });
        for (frame_id, missing) in &mut self.missing {
            if now.saturating_duration_since(missing.noticed_at) < policy.reorder_grace
                || missing.requests >= policy.max_requests
                || missing
                    .last_nack_at
                    .is_some_and(|last| now.saturating_duration_since(last) < policy.min_interval)
            {
                continue;
            }
            if missing.requests == 0 {
                // A frame that never produced a datagram has no known shard
                // count, so it counts as one loss rather than a guess.
                newly = newly.saturating_add(1);
            }
            missing.requests = missing.requests.saturating_add(1);
            missing.last_nack_at = Some(now);
            requests.push(NackRequest::whole_frame(*frame_id, 0));
        }
        for frame in self.frames.values_mut() {
            let frame_id = frame.frame_id;
            let pts_us = frame.pts_us;
            // Groups that never produced a datagram (typically the tail of a
            // frame lost in one burst) have no state to NACK individually.
            let covered: usize = frame
                .groups
                .values()
                .map(|group| usize::from(group.data_count))
                .sum();
            let tail_grace = if frame.fragment_count > 12 {
                policy.tail_grace.max(Duration::from_millis(10))
            } else {
                policy.tail_grace
            };
            if covered < usize::from(frame.fragment_count)
                && now.saturating_duration_since(frame.updated_at) >= tail_grace
            {
                if frame.nack_requests < policy.max_requests
                    && frame.last_nack_at.is_none_or(|last| {
                        now.saturating_duration_since(last) >= policy.min_interval
                    })
                {
                    if frame.nack_requests == 0 {
                        newly = newly.saturating_add(1);
                    }
                    frame.nack_requests = frame.nack_requests.saturating_add(1);
                    frame.last_nack_at = Some(now);
                    requests.push(NackRequest::whole_frame(frame_id, pts_us));
                }
                continue;
            }
            for (group_id, group) in &mut frame.groups {
                if group.complete {
                    continue;
                }
                let data_count = usize::from(group.data_count);
                let present = group.data_indices.len() + group.parity.len();
                if present >= data_count {
                    continue;
                }
                if group.nack_requests >= policy.max_requests {
                    continue;
                }
                if let Some(last) = group.last_nack_at
                    && now.saturating_duration_since(last) < policy.min_interval
                {
                    continue;
                }
                let missing_count = data_count.saturating_sub(group.data_indices.len());
                if missing_count == 0 {
                    continue;
                }
                let grace = if missing_count > usize::from(group.parity_count) {
                    policy.reorder_grace
                } else {
                    policy.tail_grace
                };
                if now.saturating_duration_since(group.last_packet_at) < grace {
                    continue;
                }

                let needed = data_count.saturating_sub(present).min(missing_count);
                if needed == 0 {
                    continue;
                }
                let indices: Vec<u8> = (0..data_count)
                    .filter_map(|index| {
                        let index = u8::try_from(index).ok()?;
                        (!group.data_indices.contains(&index)).then_some(index)
                    })
                    .take(needed)
                    .collect();
                if indices.is_empty() {
                    continue;
                }
                if group.nack_requests == 0 {
                    newly = newly.saturating_add(u32::try_from(indices.len()).unwrap_or(u32::MAX));
                }
                group.nack_requests = group.nack_requests.saturating_add(1);
                group.last_nack_at = Some(now);
                requests.push(NackRequest {
                    frame_id,
                    pts_us,
                    fec_group_id: *group_id,
                    indices,
                });
            }
        }
        self.newly_missing = self.newly_missing.saturating_add(newly);
        requests
    }
}

/// Wrapping frame-id comparison: `a` was sent after `b`.
const fn is_newer(a: u32, b: u32) -> bool {
    let delta = a.wrapping_sub(b);
    delta != 0 && delta < u32::MAX / 2
}

type RecoveredShards = Vec<(u8, Vec<u8>)>;

fn complete_group(
    frame: &mut FrameState,
    group_id: u16,
    decoders: &mut HashMap<(u8, u8), FecDecoder>,
) -> Result<(u16, RecoveredShards), ReassemblyError> {
    let group = frame
        .groups
        .get_mut(&group_id)
        .ok_or(ReassemblyError::MissingGroup(group_id))?;
    let base = group.base_fragment_index;
    let data_count = usize::from(group.data_count);

    if group.data_indices.len() == data_count {
        group.complete = true;
        group.parity.clear();
        return Ok((base, Vec::new()));
    }

    if group.data_indices.len() + group.parity.len() < data_count {
        return Ok((base, Vec::new()));
    }

    let config = FecConfig::new(group.data_count, group.parity_count)?;
    let key = (group.data_count, group.parity_count);
    if !decoders.contains_key(&key) && decoders.len() >= MAX_CACHED_DECODERS {
        decoders.clear();
    }
    let decoder = match decoders.entry(key) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => entry.insert(FecDecoder::new(config)?),
    };
    let mut shards: Vec<Option<Vec<u8>>> = vec![None; config.total_shards()];
    for &index in &group.data_indices {
        let global_index = base + u16::from(index);
        if let Some(shard) = frame.data.get(&global_index)
            && let Some(slot) = shards.get_mut(usize::from(index))
        {
            *slot = Some(shard.clone());
        }
    }
    for (index, shard) in &group.parity {
        if let Some(slot) = shards.get_mut(usize::from(*index)) {
            *slot = Some(shard.clone());
        }
    }

    decoder.reconstruct_data(&mut shards)?;

    let mut recovered = Vec::new();
    for index in 0..data_count {
        let index_u8 = u8::try_from(index)
            .map_err(|_| ReassemblyError::InvalidGroup("data index exceeds u8"))?;
        if !group.data_indices.contains(&index_u8) {
            let shard = shards
                .get_mut(index)
                .and_then(Option::take)
                .ok_or(ReassemblyError::MissingShard(u16::from(index_u8)))?;
            recovered.push((index_u8, shard));
        }
    }

    group.complete = true;
    group.data_indices.clear();
    group.parity.clear();
    Ok((base, recovered))
}

fn assemble(frame: &FrameState) -> Result<CompletedFrame, ReassemblyError> {
    let mut data = Vec::with_capacity(frame.frame_size);
    for index in 0..frame.fragment_count {
        let shard = frame
            .data
            .get(&index)
            .ok_or(ReassemblyError::MissingShard(index))?;
        data.extend_from_slice(shard);
    }
    if data.len() < frame.frame_size {
        return Err(ReassemblyError::ShortFrame {
            expected: frame.frame_size,
            actual: data.len(),
        });
    }
    data.truncate(frame.frame_size);
    let actual_checksum = frame_checksum(&data);
    if actual_checksum != frame.checksum {
        return Err(ReassemblyError::ChecksumMismatch {
            frame_id: frame.frame_id,
            expected: frame.checksum,
            actual: actual_checksum,
        });
    }
    Ok(CompletedFrame {
        frame_id: frame.frame_id,
        pts_us: frame.pts_us,
        keyframe: frame.keyframe,
        data,
        input_seq: frame.input_seq,
    })
}

/// Reassembly errors.
#[derive(Debug, Error)]
pub enum ReassemblyError {
    #[error("packet error: {0}")]
    Packet(#[from] PacketError),
    #[error("media authentication error: {0}")]
    Crypto(#[from] crate::crypto::CryptoError),
    #[error("FEC error: {0}")]
    Fec(#[from] FecError),
    #[error("frame {0} is larger than the limit")]
    FrameTooLarge(u32),
    #[error("frame {0} metadata changed between fragments")]
    MetadataMismatch(u32),
    #[error("invalid FEC group: {0}")]
    InvalidGroup(&'static str),
    #[error("missing frame {0}")]
    MissingFrame(u32),
    #[error("missing FEC group {0}")]
    MissingGroup(u16),
    #[error("missing fragment or shard {0}")]
    MissingShard(u16),
    #[error("assembled frame is short: expected {expected}, got {actual}")]
    ShortFrame { expected: usize, actual: usize },
    #[error("frame {frame_id} checksum mismatch: expected {expected:#x}, got {actual:#x}")]
    ChecksumMismatch {
        frame_id: u32,
        expected: u32,
        actual: u32,
    },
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
    use crate::nack::NackPolicy;
    use crate::packet::{HEADER_SIZE, PacketFlags, PacketHeader};
    use std::time::Duration;

    const SESSION: u32 = 42;

    fn make_packets(data: &[u8]) -> Vec<Vec<u8>> {
        make_tagged_packets(data, None)
    }

    fn make_tagged_packets(data: &[u8], input_seq: Option<u32>) -> Vec<Vec<u8>> {
        let mut fragmenter =
            Fragmenter::new(SESSION, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        fragmenter
            .fragment(FrameRef {
                frame_id: 5,
                pts_us: 1234,
                keyframe: true,
                data,
                input_seq,
            })
            .unwrap()
    }

    fn header(packet: &[u8]) -> PacketHeader {
        PacketHeader::parse(packet).unwrap().0
    }

    fn feed_all(assembler: &mut FrameAssembler, packets: &[Vec<u8>]) -> Ingest {
        let mut last = Ingest::Incomplete;
        for packet in packets {
            last = assembler.ingest_datagram(packet).unwrap();
            if matches!(last, Ingest::Frame(_)) {
                return last;
            }
        }
        last
    }

    fn frame_packets(fragmenter: &mut Fragmenter, frame_id: u32, len: usize) -> Vec<Vec<u8>> {
        fragmenter
            .fragment(FrameRef {
                frame_id,
                pts_us: frame_id * 1000,
                keyframe: frame_id == 1,
                data: &vec![u8::try_from(frame_id % 251).unwrap(); len],
                input_seq: None,
            })
            .unwrap()
    }

    fn mark_retransmit(packet: &[u8]) -> Vec<u8> {
        let mut copy = packet.to_vec();
        copy[5] |= PacketFlags::RETRANSMIT;
        copy
    }

    #[test]
    fn nacks_a_frame_that_lost_every_datagram_and_measures_the_repair() {
        let mut fragmenter =
            Fragmenter::new(SESSION, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        let first = frame_packets(&mut fragmenter, 1, 12);
        let lost = frame_packets(&mut fragmenter, 2, 12);
        let third = frame_packets(&mut fragmenter, 3, 12);
        let mut assembler = FrameAssembler::new(SESSION);
        assert!(matches!(feed_all(&mut assembler, &first), Ingest::Frame(_)));
        assert!(matches!(feed_all(&mut assembler, &third), Ingest::Frame(_)));

        let policy = NackPolicy::adaptive(None);
        let soon = Instant::now() + Duration::from_millis(1);
        assert_eq!(
            assembler.nack_candidates(soon, policy),
            Vec::<NackRequest>::new(),
            "reorder grace first"
        );
        let later = Instant::now() + Duration::from_millis(10);
        let requests = assembler.nack_candidates(later, policy);
        assert_eq!(requests, vec![NackRequest::whole_frame(2, 0)]);
        assert_eq!(
            assembler.nack_candidates(later, policy),
            Vec::<NackRequest>::new(),
            "retry waits for min_interval"
        );

        let repaired: Vec<Vec<u8>> = lost
            .iter()
            .filter(|packet| header(packet).packet_type == PacketType::Video)
            .map(|packet| mark_retransmit(packet))
            .collect();
        match feed_all(&mut assembler, &repaired) {
            Ingest::Frame(frame) => assert_eq!(frame.frame_id, 2),
            other => panic!("expected the repaired frame, got {other:?}"),
        }
        assert!(assembler.srtt().is_some());
        assert!(assembler.srtt_at(Instant::now()).is_some());
        assert!(
            assembler
                .srtt_at(Instant::now() + Duration::from_secs(6))
                .is_none(),
            "stale repair RTT must expire once the link is clean"
        );
        let after = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            assembler.nack_candidates(after, policy),
            Vec::<NackRequest>::new()
        );
    }

    #[test]
    fn nacks_the_whole_frame_when_a_tail_group_never_arrived() {
        let mut fragmenter =
            Fragmenter::new(SESSION, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        // 9 fragments: groups of 4 + 4 + 1. Deliver only the first group.
        let packets = frame_packets(&mut fragmenter, 1, 70);
        let first_group: Vec<Vec<u8>> = packets
            .iter()
            .filter(|packet| header(packet).fec_group_id == header(&packets[0]).fec_group_id)
            .cloned()
            .collect();
        let mut assembler = FrameAssembler::new(SESSION);
        assert!(!matches!(
            feed_all(&mut assembler, &first_group),
            Ingest::Frame(_)
        ));
        let requests = assembler.nack_candidates(
            Instant::now() + Duration::from_millis(10),
            NackPolicy::adaptive(None),
        );
        assert_eq!(requests, vec![NackRequest::whole_frame(1, 1000)]);
    }

    #[test]
    fn a_large_frame_id_jump_is_not_treated_as_loss() {
        let mut fragmenter =
            Fragmenter::new(SESSION, HEADER_SIZE + 8, FecConfig::new(4, 2).unwrap()).unwrap();
        let first = frame_packets(&mut fragmenter, 1, 12);
        let far = frame_packets(&mut fragmenter, 1 + MAX_TRACKED_GAP + 5, 12);
        let mut assembler = FrameAssembler::new(SESSION);
        feed_all(&mut assembler, &first);
        feed_all(&mut assembler, &far);
        let requests = assembler.nack_candidates(
            Instant::now() + Duration::from_millis(10),
            NackPolicy::adaptive(None),
        );
        assert_eq!(requests, Vec::<NackRequest>::new());
    }

    #[test]
    fn assembles_intact_frame() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let mut assembler = FrameAssembler::new(SESSION);
        let result = feed_all(&mut assembler, &packets);
        match result {
            Ingest::Frame(frame) => {
                assert_eq!(frame.frame_id, 5);
                assert_eq!(frame.pts_us, 1234);
                assert!(frame.keyframe);
                assert_eq!(frame.data, data);
            }
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn carries_the_input_tag_through_to_the_completed_frame() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_tagged_packets(&data, Some(9001));
        let mut assembler = FrameAssembler::new(SESSION);
        match feed_all(&mut assembler, &packets) {
            Ingest::Frame(frame) => assert_eq!(frame.input_seq, Some(9001)),
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn an_untagged_frame_reports_no_input_tag() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let mut assembler = FrameAssembler::new(SESSION);
        match feed_all(&mut assembler, &packets) {
            Ingest::Frame(frame) => assert_eq!(frame.input_seq, None),
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn rejects_a_corrupt_assembled_frame() {
        let data: Vec<u8> = (0..37).collect();
        let mut packets = make_packets(&data);
        let first = packets.first_mut().expect("at least one packet");
        let last = first.len() - 1;
        first[last] ^= 0x5a;

        let mut assembler = FrameAssembler::new(SESSION);
        let mut result = Ok(Ingest::Incomplete);
        for packet in &packets {
            result = assembler.ingest_datagram(packet);
            if result.is_err() {
                break;
            }
        }
        assert!(matches!(
            result,
            Err(ReassemblyError::ChecksumMismatch { .. })
        ));
    }

    #[test]
    fn recovers_two_missing_data_shards() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 1 | 3))
            })
            .collect();

        let mut assembler = FrameAssembler::new(SESSION);
        match feed_all(&mut assembler, &kept) {
            Ingest::Frame(frame) => assert_eq!(frame.data, data),
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn recovers_lost_tail_data_from_self_describing_parity() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                header.fragment_index != 4 || header.is_parity()
            })
            .collect();

        let mut assembler = FrameAssembler::new(SESSION);
        match feed_all(&mut assembler, &kept) {
            Ingest::Frame(frame) => assert_eq!(frame.data, data),
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn waits_when_parity_is_not_enough_and_recovers_on_late_packet() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let dropped: Vec<Vec<u8>> = packets
            .iter()
            .filter(|packet| {
                let header = header(packet);
                header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 0 | 1 | 3)
            })
            .cloned()
            .collect();
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 0 | 1 | 3))
            })
            .collect();

        let mut assembler = FrameAssembler::new(SESSION);
        assert!(!matches!(feed_all(&mut assembler, &kept), Ingest::Frame(_)));
        match feed_all(&mut assembler, &dropped) {
            Ingest::Frame(frame) => assert_eq!(frame.data, data),
            other => panic!("expected frame, got {other:?}"),
        }
    }

    #[test]
    fn ignores_late_duplicates_and_other_sessions() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let mut assembler = FrameAssembler::new(SESSION);
        assert!(matches!(
            feed_all(&mut assembler, &packets),
            Ingest::Frame(_)
        ));
        assert_eq!(
            assembler.ingest_datagram(&packets[0]).unwrap(),
            Ingest::Ignored
        );

        let (mut header, payload) = PacketHeader::parse(&packets[0]).unwrap();
        header.session_id = SESSION + 1;
        assert_eq!(assembler.ingest(header, payload).unwrap(), Ingest::Ignored);
    }

    #[test]
    fn parity_flag_marks_a_parity_packet() {
        let packets = make_packets(&[1, 2, 3]);
        let parity = packets
            .iter()
            .map(|packet| header(packet))
            .find(|header| header.is_parity())
            .unwrap();
        assert_ne!(parity.flags & PacketFlags::FEC_PARITY, 0);
        assert_eq!(parity.packet_type, PacketType::Parity);
    }

    #[test]
    fn fec_first_means_no_nack_when_parity_can_heal() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 1 | 3))
            })
            .collect();

        let mut assembler = FrameAssembler::new(SESSION);
        assert!(matches!(feed_all(&mut assembler, &kept), Ingest::Frame(_)));
        let policy = NackPolicy::default();
        assert_eq!(
            assembler.nack_candidates(Instant::now() + Duration::from_secs(1), policy),
            Vec::new()
        );
    }

    #[test]
    fn nack_waits_out_grace_and_requests_only_the_deficit() {
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 0 | 1 | 3))
            })
            .collect();

        let mut assembler = FrameAssembler::new(SESSION);
        assert!(!matches!(feed_all(&mut assembler, &kept), Ingest::Frame(_)));
        let policy = NackPolicy::new(
            Duration::from_millis(100),
            Duration::from_millis(100),
            Duration::from_millis(200),
            2,
        )
        .unwrap();

        assert_eq!(
            assembler.nack_candidates(Instant::now(), policy),
            Vec::new()
        );
        let requests =
            assembler.nack_candidates(Instant::now() + Duration::from_millis(150), policy);
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].frame_id, 5);
        assert_eq!(requests[0].fec_group_id, 0);
        // Present: data 2 + parity 0/1 = 3 of K=4. The deficit is one shard.
        assert_eq!(requests[0].indices, vec![0]);

        assert_eq!(
            assembler.nack_candidates(Instant::now() + Duration::from_millis(200), policy),
            Vec::new()
        );
        let second = assembler.nack_candidates(Instant::now() + Duration::from_millis(400), policy);
        assert_eq!(second.len(), 1);
        assert_eq!(
            assembler.nack_candidates(Instant::now() + Duration::from_millis(700), policy),
            Vec::new()
        );
    }

    #[test]
    fn lost_packet_is_counted_once_across_arbitrary_nack_retries() {
        // Generalized regression for commit 58bdbb58c: regardless of
        // `max_requests` (1..=8), `take_newly_missing` must count each missing
        // shard once, never once per NACK retry.
        let data: Vec<u8> = (0..37).collect();
        let packets = make_packets(&data);
        let kept: Vec<Vec<u8>> = packets
            .into_iter()
            .filter(|packet| {
                let header = header(packet);
                !(header.fec_group_id == 0
                    && !header.is_parity()
                    && matches!(header.fec_index, 0 | 1 | 3))
            })
            .collect();

        for max_requests in 1u8..=8 {
            let mut assembler = FrameAssembler::new(SESSION);
            assert!(!matches!(feed_all(&mut assembler, &kept), Ingest::Frame(_)));
            let policy = NackPolicy::new(
                Duration::from_millis(10),
                Duration::from_millis(10),
                Duration::from_millis(20),
                max_requests,
            )
            .unwrap();
            let base = Instant::now();
            let mut total_emitted_requests = 0usize;
            let mut total_newly_missing = 0u32;
            for step in 1..=u64::from(max_requests) + 2 {
                let reqs =
                    assembler.nack_candidates(base + Duration::from_millis(step * 25), policy);
                total_emitted_requests += reqs.len();
                total_newly_missing += assembler.take_newly_missing();
            }
            assert_eq!(total_emitted_requests, usize::from(max_requests));
            assert_eq!(
                total_newly_missing, 1,
                "max_requests={max_requests} must still count the 1 missing shard once"
            );
        }
    }

    #[test]
    fn rejects_excessive_fec_groups_on_a_single_frame() {
        let mut assembler = FrameAssembler::new(SESSION);
        let payload = [0xAB; 8];
        // A frame with fragment_count = 2 can have at most 2 distinct FEC groups.
        for group_id in 0u16..3 {
            let hdr = PacketHeader {
                packet_type: PacketType::Parity,
                flags: PacketFlags::FEC_PARITY,
                session_id: SESSION,
                sequence: u32::from(group_id),
                frame_id: 99,
                pts_us: 0,
                frame_size: 16,
                fragment_index: 0,
                fragment_count: 2,
                fec_group_id: group_id,
                fec_index: 1,
                fec_data_count: 1,
                fec_parity_count: 1,
                payload_len: 8,
                frame_checksum: 0,
                send_time_us: None,
                input_seq: None,
            };
            let datagram = hdr.encode(&payload).unwrap();
            let res = assembler.ingest_datagram(&datagram);
            if group_id < 2 {
                assert!(res.is_ok(), "group {group_id} should be accepted");
            } else {
                assert!(
                    matches!(res, Err(ReassemblyError::InvalidGroup(_))),
                    "group {group_id} exceeds fragment_count and must be rejected"
                );
            }
        }
    }
}
