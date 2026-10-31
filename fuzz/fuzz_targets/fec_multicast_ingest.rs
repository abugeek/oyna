#![no_main]

use libfuzzer_sys::fuzz_target;
use oyna_stream::{FecChunkHeader, FecDecoder, MulticastPacket};

fuzz_target!(|data: &[u8]| {
    let mut decoder = FecDecoder::new();

    // Parse arbitrary datagrams and feed a packet stream through the decoder,
    // pruning exactly as `MulticastReceiver::recv_packet` does.
    for chunk in data.chunks(1200) {
        if let Ok(packet) = MulticastPacket::from_bytes(chunk) {
            let _ = decoder.ingest_packet(packet);
            decoder.prune(32);
        }
    }

    // Construct hostile headers directly so k == 0, out-of-range indexes,
    // oversized chunks and mid-group shape changes are always reachable.
    if data.len() >= 8 {
        let header = FecChunkHeader {
            group_id: u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
            k: data[0],
            chunk_index: data[1],
            is_parity: data[2] != 0,
            is_last_group: data[3] != 0,
            chunk_len: u16::from_be_bytes([data[4], data[5]]),
            total_group_data_bytes: u32::from(u16::from_be_bytes([data[6], data[7]])),
        };
        let _ = decoder.ingest_packet(MulticastPacket {
            header,
            payload: data[8..].to_vec(),
        });
        decoder.prune(32);
    }
});
