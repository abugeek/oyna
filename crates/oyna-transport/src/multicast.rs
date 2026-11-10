//! LAN UDP Multicast Engine with XOR Forward Error Correction (FEC).
//!
//! Enables 1-to-many screen broadcasting (e.g. classroom, presentation, studio mode)
//! over IPv4 multicast (`oyna_policy::MULTICAST_GROUP_V4`:`MULTICAST_PORT`). Uses chunking and XOR parity FEC
//! to withstand single-packet loss per group on lossy Wi-Fi without retransmissions.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::UdpSocket;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use thiserror::Error;

/// Canonical LAN spectator group, shared with every consumer via `oyna_policy`.
pub const MULTICAST_IPV4_ADDR: Ipv4Addr = Ipv4Addr::new(
    oyna_policy::MULTICAST_GROUP_V4[0],
    oyna_policy::MULTICAST_GROUP_V4[1],
    oyna_policy::MULTICAST_GROUP_V4[2],
    oyna_policy::MULTICAST_GROUP_V4[3],
);
pub const MULTICAST_PORT: u16 = oyna_policy::MULTICAST_PORT;
pub const MULTICAST_MAGIC: [u8; 4] = *b"OPMC";
pub const CHUNK_HEADER_SIZE: usize = 16;
pub const DEFAULT_CHUNK_SIZE: usize = 1200;
pub const DEFAULT_FEC_K: u8 = 4;
/// Largest chunk payload a decoder will accept from the network.
pub const MAX_CHUNK_SIZE: usize = 4096;
/// Largest number of incomplete groups the receiver keeps before evicting the oldest.
pub const MAX_OPEN_GROUPS: usize = 256;
/// Largest number of completed group IDs remembered for duplicate suppression.
pub const MAX_COMPLETED_GROUPS: usize = 4096;

#[derive(Debug, Error)]
pub enum MulticastError {
    #[error("Socket I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid multicast packet magic: {0:?}")]
    InvalidMagic([u8; 4]),
    #[error("Packet too short: {0} bytes")]
    PacketTooShort(usize),
    #[error("Invalid multicast header: {0}")]
    InvalidHeader(&'static str),
    #[error("Group data {0} bytes exceeds the 16-bit wire field")]
    GroupTooLarge(u32),
    #[error("Chunk length {len} exceeds the maximum {max}")]
    ChunkTooLarge { len: usize, max: usize },
    #[error("Unrecoverable packet loss in group {0}")]
    UnrecoverableLoss(u32),
}

/// Header for each multicast UDP chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FecChunkHeader {
    pub group_id: u32,
    pub k: u8,
    pub chunk_index: u8,
    pub is_parity: bool,
    pub is_last_group: bool,
    pub chunk_len: u16,
    pub total_group_data_bytes: u32,
}

impl FecChunkHeader {
    pub fn serialize(&self, buf: &mut [u8; CHUNK_HEADER_SIZE]) -> Result<(), MulticastError> {
        let total_group_data_bytes = u16::try_from(self.total_group_data_bytes)
            .map_err(|_| MulticastError::GroupTooLarge(self.total_group_data_bytes))?;
        buf[0..4].copy_from_slice(&MULTICAST_MAGIC);
        buf[4..8].copy_from_slice(&self.group_id.to_be_bytes());
        buf[8] = self.k;
        buf[9] = self.chunk_index;
        buf[10] = u8::from(self.is_parity);
        buf[11] = u8::from(self.is_last_group);
        buf[12..14].copy_from_slice(&self.chunk_len.to_be_bytes());
        buf[14..16].copy_from_slice(&total_group_data_bytes.to_be_bytes());
        Ok(())
    }

    pub fn deserialize(bytes: &[u8]) -> Result<Self, MulticastError> {
        let header: &[u8; CHUNK_HEADER_SIZE] = bytes
            .get(..CHUNK_HEADER_SIZE)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(MulticastError::PacketTooShort(bytes.len()))?;
        if header[0..4] != MULTICAST_MAGIC {
            let magic: [u8; 4] = header[0..4].try_into().unwrap_or_default();
            return Err(MulticastError::InvalidMagic(magic));
        }

        let group_id = u32::from_be_bytes(header[4..8].try_into().unwrap_or_default());
        let k = header[8];
        let chunk_index = header[9];
        let is_parity = header[10] != 0;
        let is_last_group = header[11] != 0;
        let chunk_len = u16::from_be_bytes(header[12..14].try_into().unwrap_or_default());
        let total_group_data_bytes = u32::from(u16::from_be_bytes(
            header[14..16].try_into().unwrap_or_default(),
        ));

        Ok(Self {
            group_id,
            k,
            chunk_index,
            is_parity,
            is_last_group,
            chunk_len,
            total_group_data_bytes,
        })
    }
}

/// A serialized UDP datagram containing header and payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MulticastPacket {
    pub header: FecChunkHeader,
    pub payload: Vec<u8>,
}

impl MulticastPacket {
    pub fn to_bytes(&self) -> Result<Vec<u8>, MulticastError> {
        let mut buf = vec![0u8; CHUNK_HEADER_SIZE + self.payload.len()];
        let mut hdr_bytes = [0u8; CHUNK_HEADER_SIZE];
        self.header.serialize(&mut hdr_bytes)?;
        if let Some(dst) = buf.get_mut(..CHUNK_HEADER_SIZE) {
            dst.copy_from_slice(&hdr_bytes);
        }
        if let Some(dst) = buf.get_mut(CHUNK_HEADER_SIZE..) {
            dst.copy_from_slice(&self.payload);
        }
        Ok(buf)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MulticastError> {
        let header = FecChunkHeader::deserialize(bytes)?;
        let payload = bytes.get(CHUNK_HEADER_SIZE..).unwrap_or_default().to_vec();
        Ok(Self { header, payload })
    }
}

/// Splits raw video or tile data into FEC groups with XOR parity protection.
#[derive(Debug)]
pub struct FecEncoder {
    chunk_size: usize,
    k: u8,
    next_group_id: u32,
}

impl FecEncoder {
    pub fn new(chunk_size: usize, k: u8) -> Self {
        let k = k.max(1);
        // `total_group_data_bytes` is a `u16` on the wire, and the decoder caps
        // a chunk at `MAX_CHUNK_SIZE`. Keep every group this encoder can build
        // inside both limits instead of truncating the size later.
        let max_chunk_for_group = usize::from(u16::MAX) / usize::from(k);
        let chunk_size = chunk_size.clamp(1, MAX_CHUNK_SIZE.min(max_chunk_for_group.max(1)));
        Self {
            chunk_size,
            k,
            next_group_id: 1,
        }
    }

    /// Encodes a complete frame/tile payload into a sequence of multicast packets with FEC.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "FecEncoder::new bounds chunk_size and k so every chunk fits u16, k fits u8, and the group total fits u16"
    )]
    pub fn encode_frame(&mut self, data: &[u8]) -> Vec<MulticastPacket> {
        let mut packets = Vec::new();
        let chunks: Vec<&[u8]> = data.chunks(self.chunk_size).collect();
        let total_chunks = chunks.len();
        if total_chunks == 0 {
            return packets;
        }

        let group_slices: Vec<&[&[u8]]> = chunks.chunks(self.k as usize).collect();
        let total_groups = group_slices.len();

        for (g_idx, group) in group_slices.into_iter().enumerate() {
            let group_id = self.next_group_id;
            self.next_group_id = self.next_group_id.wrapping_add(1);
            let is_last_group = g_idx + 1 == total_groups;

            let k_actual = group.len() as u8;
            let total_data_bytes: u32 = group.iter().map(|c| c.len() as u32).sum();
            let max_chunk_len = group.iter().map(|c| c.len()).max().unwrap_or(0);

            // Compute XOR parity chunk
            let mut parity_buf = vec![0u8; max_chunk_len];
            for chunk in group {
                for (i, byte) in chunk.iter().enumerate() {
                    if let Some(slot) = parity_buf.get_mut(i) {
                        *slot ^= *byte;
                    }
                }
            }

            // Emit data packets
            for (idx, chunk) in group.iter().enumerate() {
                packets.push(MulticastPacket {
                    header: FecChunkHeader {
                        group_id,
                        k: k_actual,
                        chunk_index: idx as u8,
                        is_parity: false,
                        is_last_group,
                        chunk_len: chunk.len() as u16,
                        total_group_data_bytes: total_data_bytes,
                    },
                    payload: chunk.to_vec(),
                });
            }

            // Emit XOR parity packet
            packets.push(MulticastPacket {
                header: FecChunkHeader {
                    group_id,
                    k: k_actual,
                    chunk_index: k_actual,
                    is_parity: true,
                    is_last_group,
                    chunk_len: max_chunk_len as u16,
                    total_group_data_bytes: total_data_bytes,
                },
                payload: parity_buf,
            });
        }

        packets
    }
}

/// Reconstructs full payloads from multicast packets, applying XOR FEC recovery if needed.
#[derive(Debug, Default)]
pub struct FecDecoder {
    groups: HashMap<u32, GroupBuffer>,
    completed_groups: HashSet<u32>,
    completed_order: VecDeque<u32>,
    next_open_seq: u64,
}

#[derive(Debug)]
struct GroupBuffer {
    k: u8,
    is_last_group: bool,
    total_data_bytes: u32,
    received_data: HashMap<u8, Vec<u8>>,
    parity: Option<Vec<u8>>,
    /// Monotonic insertion order, used to evict the oldest group first.
    opened_seq: u64,
}

impl FecDecoder {
    pub fn new() -> Self {
        Self {
            groups: HashMap::new(),
            completed_groups: HashSet::new(),
            completed_order: VecDeque::new(),
            next_open_seq: 0,
        }
    }

    /// Adds a received multicast packet. If the group becomes completely recovered,
    /// returns the group ID and the decoded data bytes for this group.
    ///
    /// # Errors
    ///
    /// Rejects malformed headers (zero `k`, an index outside `k` data shards plus
    /// one parity shard, an oversized chunk) and a group whose `k` or total size
    /// changes mid-group.
    pub fn ingest_packet(
        &mut self,
        packet: MulticastPacket,
    ) -> Result<Option<(u32, Vec<u8>, bool)>, MulticastError> {
        let header = packet.header;
        let gid = header.group_id;

        if header.k == 0 {
            return Err(MulticastError::InvalidHeader("k must be non-zero"));
        }
        let max_index = u16::from(header.k) + 1;
        if u16::from(header.chunk_index) >= max_index {
            return Err(MulticastError::InvalidHeader(
                "chunk index is outside the k data and one parity shard",
            ));
        }
        if header.is_parity != (header.chunk_index == header.k) {
            return Err(MulticastError::InvalidHeader(
                "parity flag does not match the chunk index",
            ));
        }
        let chunk_len = usize::from(header.chunk_len);
        if chunk_len > MAX_CHUNK_SIZE || packet.payload.len() > MAX_CHUNK_SIZE {
            return Err(MulticastError::ChunkTooLarge {
                len: chunk_len.max(packet.payload.len()),
                max: MAX_CHUNK_SIZE,
            });
        }
        if chunk_len != packet.payload.len() {
            return Err(MulticastError::InvalidHeader(
                "chunk length does not match the datagram payload",
            ));
        }

        if self.completed_groups.contains(&gid) {
            return Ok(None);
        }

        if let Some(existing) = self.groups.get(&gid) {
            if existing.k != header.k || existing.total_data_bytes != header.total_group_data_bytes
            {
                return Err(MulticastError::InvalidHeader(
                    "group shape changed within one group",
                ));
            }
        } else {
            let opened_seq = self.next_open_seq;
            self.next_open_seq = self.next_open_seq.wrapping_add(1);
            self.groups.insert(
                gid,
                GroupBuffer {
                    k: header.k,
                    is_last_group: header.is_last_group,
                    total_data_bytes: header.total_group_data_bytes,
                    received_data: HashMap::new(),
                    parity: None,
                    opened_seq,
                },
            );
        }

        let Some(entry) = self.groups.get_mut(&gid) else {
            return Ok(None);
        };

        if header.is_parity {
            entry.parity = Some(packet.payload);
        } else {
            entry
                .received_data
                .insert(header.chunk_index, packet.payload);
        }

        // Check if group is complete
        let k = entry.k;
        let is_last = entry.is_last_group;

        if entry.received_data.len() == k as usize {
            // All data chunks arrived directly without needing FEC
            let mut assembled = Vec::with_capacity(entry.total_data_bytes as usize);
            for i in 0..k {
                if let Some(chunk) = entry.received_data.get(&i) {
                    assembled.extend_from_slice(chunk);
                }
            }
            self.mark_completed(gid);
            return Ok(Some((gid, assembled, is_last)));
        }

        // If exactly 1 data chunk is missing and we have parity, reconstruct it!
        if entry.received_data.len() == (k as usize).saturating_sub(1)
            && let Some(ref parity) = entry.parity
        {
            let mut missing_index = None;
            for i in 0..k {
                if !entry.received_data.contains_key(&i) {
                    missing_index = Some(i);
                    break;
                }
            }

            if let Some(missing_idx) = missing_index {
                let known_bytes_sum: u32 = entry.received_data.values().fold(0u32, |acc, chunk| {
                    acc.saturating_add(u32::try_from(chunk.len()).unwrap_or(u32::MAX))
                });
                let missing_len = entry.total_data_bytes.saturating_sub(known_bytes_sum) as usize;

                let mut recovered = vec![0u8; missing_len];
                for (byte_i, rec_byte) in recovered.iter_mut().enumerate() {
                    let mut b = parity.get(byte_i).copied().unwrap_or(0);
                    for chunk in entry.received_data.values() {
                        b ^= chunk.get(byte_i).copied().unwrap_or(0);
                    }
                    *rec_byte = b;
                }

                entry.received_data.insert(missing_idx, recovered);

                // Now assemble full group
                let mut assembled = Vec::with_capacity(entry.total_data_bytes as usize);
                for i in 0..k {
                    if let Some(chunk) = entry.received_data.get(&i) {
                        assembled.extend_from_slice(chunk);
                    }
                }
                self.mark_completed(gid);
                return Ok(Some((gid, assembled, is_last)));
            }
        }

        Ok(None)
    }

    fn mark_completed(&mut self, gid: u32) {
        self.groups.remove(&gid);
        if self.completed_groups.insert(gid) {
            self.completed_order.push_back(gid);
        }
    }

    /// Evicts the oldest incomplete groups until at most `max_entries` remain,
    /// and bounds the remembered completed group IDs.
    pub fn prune(&mut self, max_entries: usize) {
        while self.groups.len() > max_entries {
            let oldest = self
                .groups
                .iter()
                .min_by_key(|(_, group)| group.opened_seq)
                .map(|(group_id, _)| *group_id);
            let Some(group_id) = oldest else {
                break;
            };
            self.groups.remove(&group_id);
        }

        while self.completed_groups.len() > MAX_COMPLETED_GROUPS {
            let Some(group_id) = self.completed_order.pop_front() else {
                break;
            };
            self.completed_groups.remove(&group_id);
        }
    }
}

/// Multicast transmitter for screen broadcasting.
#[derive(Debug)]
pub struct MulticastBroadcaster {
    socket: UdpSocket,
    target_addr: SocketAddr,
    encoder: FecEncoder,
}

impl MulticastBroadcaster {
    pub fn bind(port: u16) -> Result<Self, MulticastError> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        let socket = UdpSocket::bind(bind_addr)?;
        socket.set_multicast_loop_v4(true)?;
        socket.set_multicast_ttl_v4(2)?;

        let target_addr = SocketAddr::V4(SocketAddrV4::new(MULTICAST_IPV4_ADDR, port));

        Ok(Self {
            socket,
            target_addr,
            encoder: FecEncoder::new(DEFAULT_CHUNK_SIZE, DEFAULT_FEC_K),
        })
    }

    pub fn broadcast_frame(&mut self, payload: &[u8]) -> Result<usize, MulticastError> {
        let packets = self.encoder.encode_frame(payload);
        let mut total_sent = 0;
        for pkt in packets {
            let bytes = pkt.to_bytes()?;
            total_sent += self.socket.send_to(&bytes, self.target_addr)?;
        }
        Ok(total_sent)
    }
}

/// Multicast receiver joining the LAN screen broadcast group.
#[derive(Debug)]
pub struct MulticastReceiver {
    socket: UdpSocket,
    decoder: FecDecoder,
}

impl MulticastReceiver {
    pub fn join(port: u16) -> Result<Self, MulticastError> {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))?;
        socket.join_multicast_v4(&MULTICAST_IPV4_ADDR, &Ipv4Addr::UNSPECIFIED)?;

        Ok(Self {
            socket,
            decoder: FecDecoder::new(),
        })
    }

    pub fn recv_packet(
        &mut self,
        buf: &mut [u8],
    ) -> Result<Option<(u32, Vec<u8>, bool)>, MulticastError> {
        let (len, _src) = self.socket.recv_from(buf)?;
        let packet = MulticastPacket::from_bytes(buf.get(..len).unwrap_or_default())?;
        let result = self.decoder.ingest_packet(packet);
        // Bound decoder memory even when hostile or lossy peers keep opening
        // new groups without ever completing them.
        self.decoder.prune(MAX_OPEN_GROUPS);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multicast_packet_header_roundtrip() {
        let hdr = FecChunkHeader {
            group_id: 101,
            k: 4,
            chunk_index: 2,
            is_parity: false,
            is_last_group: true,
            chunk_len: 1200,
            total_group_data_bytes: 4800,
        };

        let mut buf = [0u8; CHUNK_HEADER_SIZE];
        hdr.serialize(&mut buf).expect("serialize");

        let parsed = FecChunkHeader::deserialize(&buf).expect("deserialize");
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn test_fec_encode_and_direct_decode() {
        let test_data =
            b"Hello from OynaStream LAN Multicast Broadcast Engine! Testing 1234567890.";
        let mut encoder = FecEncoder::new(16, 3);
        let packets = encoder.encode_frame(test_data);

        let mut decoder = FecDecoder::new();
        let mut reconstructed = Vec::new();

        for pkt in packets {
            if let Ok(Some((_gid, data, _last))) = decoder.ingest_packet(pkt) {
                reconstructed.extend_from_slice(&data);
            }
        }

        assert_eq!(&reconstructed, test_data);
    }

    #[test]
    fn test_fec_recovery_when_data_chunk_dropped() {
        let test_data = vec![42u8; 100];
        let mut encoder = FecEncoder::new(20, 5); // 5 chunks of 20 bytes = 100 bytes (1 group)
        let packets = encoder.encode_frame(&test_data);
        assert_eq!(packets.len(), 6); // 5 data chunks + 1 parity chunk

        // Intentionally drop chunk index 2!
        let filtered_packets: Vec<MulticastPacket> = packets
            .into_iter()
            .filter(|p| p.header.chunk_index != 2 || p.header.is_parity)
            .collect();
        assert_eq!(filtered_packets.len(), 5);

        let mut decoder = FecDecoder::new();
        let mut recovered_data = None;

        for pkt in filtered_packets {
            if let Ok(Some((_gid, data, _last))) = decoder.ingest_packet(pkt) {
                recovered_data = Some(data);
            }
        }

        assert!(
            recovered_data.is_some(),
            "FEC failed to recover missing chunk"
        );
        assert_eq!(recovered_data.unwrap(), test_data);
    }

    #[test]
    fn test_fec_recovery_when_parity_chunk_dropped() {
        let test_data = vec![77u8; 80];
        let mut encoder = FecEncoder::new(20, 4);
        let packets = encoder.encode_frame(&test_data);

        // Intentionally drop the parity packet!
        let filtered_packets: Vec<MulticastPacket> = packets
            .into_iter()
            .filter(|p| !p.header.is_parity)
            .collect();

        let mut decoder = FecDecoder::new();
        let mut recovered_data = None;

        for pkt in filtered_packets {
            if let Ok(Some((_gid, data, _last))) = decoder.ingest_packet(pkt) {
                recovered_data = Some(data);
            }
        }

        assert!(recovered_data.is_some());
        assert_eq!(recovered_data.unwrap(), test_data);
    }

    fn packet(
        group_id: u32,
        k: u8,
        chunk_index: u8,
        is_parity: bool,
        chunk_len: u16,
        payload: Vec<u8>,
    ) -> MulticastPacket {
        MulticastPacket {
            header: FecChunkHeader {
                group_id,
                k,
                chunk_index,
                is_parity,
                is_last_group: false,
                chunk_len,
                total_group_data_bytes: u32::try_from(payload.len()).unwrap_or(u32::MAX),
            },
            payload,
        }
    }

    #[test]
    fn fec_encoder_keeps_group_data_inside_wire_field() {
        let mut encoder = FecEncoder::new(usize::from(u16::MAX), 4);
        let packets = encoder.encode_frame(&vec![7u8; 1_000_000]);
        assert_ne!(packets.len(), 0);
        for packet in packets {
            assert!(u16::try_from(packet.header.total_group_data_bytes).is_ok());
            let bytes = packet.to_bytes().expect("wire-safe header");
            MulticastPacket::from_bytes(&bytes).expect("roundtrip");
        }
    }

    #[test]
    fn fec_header_rejects_group_over_u16() {
        let header = FecChunkHeader {
            group_id: 1,
            k: 4,
            chunk_index: 0,
            is_parity: false,
            is_last_group: true,
            chunk_len: 1200,
            total_group_data_bytes: u32::from(u16::MAX) + 1,
        };
        let mut buf = [0u8; CHUNK_HEADER_SIZE];
        assert!(matches!(
            header.serialize(&mut buf),
            Err(MulticastError::GroupTooLarge(value))
                if value == u32::from(u16::MAX) + 1
        ));

        let packet = MulticastPacket {
            header,
            payload: vec![0; 4],
        };
        assert!(matches!(
            packet.to_bytes(),
            Err(MulticastError::GroupTooLarge(_))
        ));
    }

    #[test]
    fn fec_rejects_k_zero() {
        let mut decoder = FecDecoder::new();
        assert!(matches!(
            decoder.ingest_packet(packet(1, 0, 0, false, 1, vec![1])),
            Err(MulticastError::InvalidHeader(_))
        ));
    }

    #[test]
    fn fec_rejects_chunk_index_out_of_range() {
        let mut decoder = FecDecoder::new();
        assert!(matches!(
            decoder.ingest_packet(packet(1, 4, 5, false, 4, vec![0; 4])),
            Err(MulticastError::InvalidHeader(_))
        ));
    }

    #[test]
    fn fec_rejects_chunk_len_over_max() {
        let mut decoder = FecDecoder::new();
        let len = MAX_CHUNK_SIZE + 1;
        assert!(matches!(
            decoder.ingest_packet(packet(
                1,
                1,
                0,
                false,
                u16::try_from(len).unwrap(),
                vec![0; len]
            )),
            Err(MulticastError::ChunkTooLarge { .. })
        ));
    }

    #[test]
    fn fec_rejects_inconsistent_k_within_group() {
        let mut decoder = FecDecoder::new();
        decoder
            .ingest_packet(packet(9, 4, 0, false, 4, vec![0; 4]))
            .expect("first chunk");
        assert!(matches!(
            decoder.ingest_packet(packet(9, 3, 1, false, 4, vec![0; 4])),
            Err(MulticastError::InvalidHeader(_))
        ));
    }

    #[test]
    fn multicast_receiver_prunes_old_groups() {
        let mut decoder = FecDecoder::new();
        for group_id in 1..=3 {
            decoder
                .ingest_packet(packet(group_id, 4, 0, false, 4, vec![1; 4]))
                .expect("open group");
        }

        decoder.prune(2);

        assert!(!decoder.groups.contains_key(&1), "oldest group must go");
        assert!(decoder.groups.contains_key(&2));
        assert!(decoder.groups.contains_key(&3));
    }
}
