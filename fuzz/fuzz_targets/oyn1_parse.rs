#![no_main]

use libfuzzer_sys::fuzz_target;
use oyna_protocol::{
    decode_frame, decode_frame_exact, decode_header, encode_frame_raw, PacketType,
};

fuzz_target!(|data: &[u8]| {
    // Header-only path: must reject oversized lengths before a caller could
    // allocate, and must never panic on an arbitrary prefix.
    if let Ok(header) = decode_header(data) {
        let _ = header.payload_len_usize();
        let _ = header.packet_type();
    }

    // Lenient buffer path and the exact variant.
    if let Ok(frame) = decode_frame(data) {
        let _ = decode_frame_exact(data.get(..frame.consumed).unwrap_or_default());
        let _ = encode_frame_raw(frame.header.raw_type, frame.header.flags, frame.payload);
    }
    let _ = decode_frame_exact(data);

    // Strict type parsing is also part of the public surface.
    let _ = PacketType::try_from(data.first().copied().unwrap_or(0));
});
