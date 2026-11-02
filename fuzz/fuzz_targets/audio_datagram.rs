#![no_main]

//! OYN2 audio datagrams (`crates/oyna-transport/src/audio.rs`).
//!
//! One datagram carries 1-4 Opus frames plus redundant copies. The decoder must
//! reject a frame count outside that range, a length that would read past the
//! payload and trailing bytes, and must never allocate from a wire length.

use libfuzzer_sys::fuzz_target;
use oyna_transport::audio::AudioDatagram;
use oyna_transport::packet::PacketHeader;

fn exercise(datagram: &AudioDatagram) {
    let mut touched = u64::from(datagram.encoding)
        .wrapping_add(u64::from(datagram.channels))
        .wrapping_add(u64::from(datagram.sample_rate))
        .wrapping_add(u64::from(datagram.frame_duration_us));
    for frame in &datagram.frames {
        touched = touched.wrapping_add(u64::from(frame.sequence));
        touched = touched.wrapping_add(frame.pts_us);
        touched = touched.wrapping_add(frame.data.len() as u64);
        touched = touched.wrapping_add(frame.data.iter().map(|byte| u64::from(*byte)).sum());
    }
    std::hint::black_box(touched);
}

fuzz_target!(|data: &[u8]| {
    // The realistic path: a sealed (already opened here) OYN2 datagram whose
    // header names the newest audio sequence.
    if let Ok((header, payload)) = PacketHeader::parse(data) {
        if let Ok(datagram) = AudioDatagram::from_packet(&header, payload) {
            exercise(&datagram);
        }
    }

    // The bare payload path, with an arbitrary newest sequence.
    let sequence = data
        .get(..4)
        .and_then(|prefix| <[u8; 4]>::try_from(prefix).ok())
        .map(u32::from_be_bytes)
        .unwrap_or_default();
    if let Ok(datagram) = AudioDatagram::decode_payload(sequence, data) {
        exercise(&datagram);
    }
});
