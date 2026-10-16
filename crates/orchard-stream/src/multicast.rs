//! OrchardStream LAN UDP Multicast Engine with XOR Forward Error Correction (FEC).
//!
//! Enables 1-to-many screen broadcasting (e.g. classroom, presentation, studio mode)
//! over IPv4 multicast `239.255.77.88:5991`. Uses chunking and XOR parity FEC
//! to withstand single-packet loss per group on lossy Wi-Fi without retransmissions.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use thiserror::Error;
use tokio::net::UdpSocket;

pub const MULTICAST_IPV4_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 77, 88);
pub const MULTICAST_PORT: u16 = 5991;
pub const MULTICAST_MAGIC: [u8; 4] = *b"OPMC";
pub const CHUNK_HEADER_SIZE: usize = 16;
pub const DEFAULT_CHUNK_SIZE: usize = 1200;
pub const DEFAULT_FEC_K: u8 = 4;

#[derive(Debug, Error)]
pub enum MulticastError {
    #[error("Socket I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid multicast packet magic: {0:?}")]
    InvalidMagic([u8; 4]),
    #[error("Packet too short: {0} bytes")]
    PacketTooShort(usize),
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
    pub fn serialize(&self, buf: &mut [u8; CHUNK_HEADER_SIZE]) {
        buf[0..4].copy_from_slice(&MULTICAST_MAGIC);
        buf[4..8].copy_from_slice(&self.group_id.to_be_bytes());
        buf[8] = self.k;
        buf[9] = self.chunk_index;
        buf[10] = u8::from(self.is_parity);
        buf[11] = u8::from(self.is_last_group);
        buf[12..14].copy_from_slice(&self.chunk_len.to_be_bytes());
        buf[14..16].copy_from_slice(&(self.total_group_data_bytes as u16).to_be_bytes());
    }

    pub fn deserialize(bytes: &[u8]) -> Result<Self, MulticastError> {
        if bytes.len() < CHUNK_HEADER_SIZE {
            return Err(MulticastError::PacketTooShort(bytes.len()));
        }
        if bytes[0..4] != MULTICAST_MAGIC {
            let magic: [u8; 4] = bytes[0..4].try_into().unwrap_or_default();
            return Err(MulticastError::InvalidMagic(magic));
        }

        let group_id = u32::from_be_bytes(bytes[4..8].try_into().unwrap_or_default());
        let k = bytes[8];
        let chunk_index = bytes[9];
        let is_parity = bytes[10] != 0;
        let is_last_group = bytes[11] != 0;
        let chunk_len = u16::from_be_bytes(bytes[12..14].try_into().unwrap_or_default());
        let total_group_data_bytes = u32::from(u16::from_be_bytes(
            bytes[14..16].try_into().unwrap_or_default(),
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
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = vec![0u8; CHUNK_HEADER_SIZE + self.payload.len()];
        let mut hdr_bytes = [0u8; CHUNK_HEADER_SIZE];
        self.header.serialize(&mut hdr_bytes);
        buf[0..CHUNK_HEADER_SIZE].copy_from_slice(&hdr_bytes);
        buf[CHUNK_HEADER_SIZE..].copy_from_slice(&self.payload);
        buf
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MulticastError> {
        let header = FecChunkHeader::deserialize(bytes)?;
        let payload = bytes[CHUNK_HEADER_SIZE..].to_vec();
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
        Self {
            chunk_size: chunk_size.max(1),
            k: k.max(1),
            next_group_id: 1,
        }
    }

    /// Encodes a complete frame/tile payload into a sequence of multicast packets with FEC.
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
                    parity_buf[i] ^= *byte;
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
}

#[derive(Debug)]
struct GroupBuffer {
    k: u8,
    is_last_group: bool,
    total_data_bytes: u32,
    received_data: HashMap<u8, Vec<u8>>,
    parity: Option<Vec<u8>>,
}

impl FecDecoder {
    pub fn new() -> Self {
        Self {
            groups: HashMap::new(),
            completed_groups: HashSet::new(),
        }
    }

    /// Adds a received multicast packet. If the group becomes completely recovered,
    /// returns the group ID and the decoded data bytes for this group.
    pub fn ingest_packet(
        &mut self,
        packet: MulticastPacket,
    ) -> Result<Option<(u32, Vec<u8>, bool)>, MulticastError> {
        let gid = packet.header.group_id;
        if self.completed_groups.contains(&gid) {
            return Ok(None);
        }

        let entry = self.groups.entry(gid).or_insert_with(|| GroupBuffer {
            k: packet.header.k,
            is_last_group: packet.header.is_last_group,
            total_data_bytes: packet.header.total_group_data_bytes,
            received_data: HashMap::new(),
            parity: None,
        });

        if packet.header.is_parity {
            entry.parity = Some(packet.payload);
        } else {
            entry
                .received_data
                .insert(packet.header.chunk_index, packet.payload);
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
            self.groups.remove(&gid);
            self.completed_groups.insert(gid);
            return Ok(Some((gid, assembled, is_last)));
        }

        // If exactly 1 data chunk is missing and we have parity, reconstruct it!
        if entry.received_data.len() == (k as usize).saturating_sub(1) {
            if let Some(ref parity) = entry.parity {
                let mut missing_index = None;
                for i in 0..k {
                    if !entry.received_data.contains_key(&i) {
                        missing_index = Some(i);
                        break;
                    }
                }

                if let Some(missing_idx) = missing_index {
                    let known_bytes_sum: u32 =
                        entry.received_data.values().map(|c| c.len() as u32).sum();
                    let missing_len =
                        entry.total_data_bytes.saturating_sub(known_bytes_sum) as usize;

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
                    self.groups.remove(&gid);
                    self.completed_groups.insert(gid);
                    return Ok(Some((gid, assembled, is_last)));
                }
            }
        }

        Ok(None)
    }

    /// Prune old uncompleted groups to prevent memory leakage if excessive loss occurs.
    pub fn prune(&mut self, max_entries: usize) {
        if self.groups.len() > max_entries {
            self.groups.clear();
            self.completed_groups.clear();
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
    pub async fn bind(port: u16) -> Result<Self, MulticastError> {
        let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        let socket = UdpSocket::bind(bind_addr).await?;
        socket.set_multicast_loop_v4(true)?;
        socket.set_multicast_ttl_v4(2)?;

        let target_addr = SocketAddr::V4(SocketAddrV4::new(MULTICAST_IPV4_ADDR, port));

        Ok(Self {
            socket,
            target_addr,
            encoder: FecEncoder::new(DEFAULT_CHUNK_SIZE, DEFAULT_FEC_K),
        })
    }

    pub async fn broadcast_frame(&mut self, payload: &[u8]) -> Result<usize, MulticastError> {
        let packets = self.encoder.encode_frame(payload);
        let mut total_sent = 0;
        for pkt in packets {
            let bytes = pkt.to_bytes();
            total_sent += self.socket.send_to(&bytes, self.target_addr).await?;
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
    pub async fn join(port: u16) -> Result<Self, MulticastError> {
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).await?;
        socket.join_multicast_v4(MULTICAST_IPV4_ADDR, Ipv4Addr::UNSPECIFIED)?;

        Ok(Self {
            socket,
            decoder: FecDecoder::new(),
        })
    }

    pub async fn recv_packet(
        &mut self,
        buf: &mut [u8],
    ) -> Result<Option<(u32, Vec<u8>, bool)>, MulticastError> {
        let (len, _src) = self.socket.recv_from(buf).await?;
        let packet = MulticastPacket::from_bytes(&buf[..len])?;
        self.decoder.ingest_packet(packet)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::nonminimal_bool)]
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
        hdr.serialize(&mut buf);

        let parsed = FecChunkHeader::deserialize(&buf).expect("deserialize");
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn test_fec_encode_and_direct_decode() {
        let test_data =
            b"Hello from OrchardStream LAN Multicast Broadcast Engine! Testing 1234567890.";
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
}
