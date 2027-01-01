//! The steady-state packet seal/open hot path (`seal_into` / `open_into`) must
//! not allocate.
//!
//! The counter covers the whole process, and the test harness starts threads
//! that allocate. This file has no harness, so only this thread is counted.
//! `cargo test` runs it. cargo-nextest would skip it, as it lists no tests.

#![allow(missing_docs, clippy::expect_used)]

use oyna_transport::crypto::{MediaCipher, SESSION_NONCE_LEN};
use oyna_transport::packet::{PacketFlags, PacketHeader, PacketType};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

fn main() {
    let nonce = [0x24u8; SESSION_NONCE_LEN];
    let seal_cipher = MediaCipher::from_session(&[0x42; 32], &nonce).expect("create seal cipher");
    let open_cipher = MediaCipher::from_session(&[0x42; 32], &nonce).expect("create open cipher");

    let mut plain = vec![0xABu8; 1_100];
    let mut header = PacketHeader {
        packet_type: PacketType::Video,
        flags: PacketFlags::KEYFRAME | PacketFlags::SEND_TIME,
        session_id: 7,
        sequence: 1,
        frame_id: 1,
        pts_us: 1_000,
        frame_size: 1_100,
        fragment_index: 0,
        fragment_count: 1,
        fec_group_id: 0,
        fec_index: 0,
        fec_data_count: 1,
        fec_parity_count: 0,
        payload_len: 1_100,
        frame_checksum: 0,
        send_time_us: Some(0),
        input_seq: None,
    };

    let mut sealed = Vec::with_capacity(2048);
    let mut opened = Vec::with_capacity(2048);
    let mut datagram = header.encode(&plain).expect("encode datagram");

    // Warm up capacity outside the allocation measurement region.
    for seq in 1..=8u32 {
        header.sequence = seq;
        header
            .write_into(&mut datagram)
            .expect("write warmup header");
        seal_cipher
            .seal_into(7, u64::from(seq), &datagram, Some(seq * 100), &mut sealed)
            .expect("warmup seal");
        let counter = open_cipher
            .open_into(7, &sealed, &mut opened)
            .expect("warmup open");
        assert_eq!(counter, u64::from(seq));
    }

    let region = Region::new(GLOBAL);
    for seq in 9..=1_008u32 {
        header.sequence = seq;
        header
            .write_into(&mut datagram)
            .expect("write steady header");
        let body_byte = u8::try_from(seq & 0xFF).unwrap_or(0);
        plain[0] = body_byte;
        let header_len = header.wire_len();
        datagram[header_len..].copy_from_slice(&plain);

        seal_cipher
            .seal_into(7, u64::from(seq), &datagram, Some(seq * 100), &mut sealed)
            .expect("steady-state seal");
        let counter = open_cipher
            .open_into(7, &sealed, &mut opened)
            .expect("steady-state open");

        assert_eq!(counter, u64::from(seq));
        assert_eq!(&opened[44..48], &(seq * 100).to_be_bytes());
        assert_eq!(opened[header_len], body_byte);
    }
    let stats = region.change();
    assert_eq!(
        stats.allocations, 0,
        "steady-state seal_into/open_into must perform zero heap allocations, got {stats:?}"
    );
}
