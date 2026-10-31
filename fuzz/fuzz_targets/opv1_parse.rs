#![no_main]

use libfuzzer_sys::fuzz_target;
use orchardpane_transport::opv1;

fuzz_target!(|data: &[u8]| {
    // Header-only path: must reject oversized lengths before a caller could
    // allocate, and must never panic on an arbitrary prefix.
    if let Ok(header) = opv1::decode_header(data) {
        let _ = header.payload_len_usize();
        let _ = opv1::PacketType::try_from(header.kind.wire_id());
    }

    // Lenient buffer path and the exact variant.
    if let Ok(packet) = opv1::decode_packet(data) {
        let _ = opv1::decode_packet_exact(data.get(..packet.consumed).unwrap_or_default());
        let _ = opv1::encode_packet(
            opv1::PacketType::from_wire(packet.header.kind.wire_id()),
            packet.header.flags,
            packet.payload,
        );
    }
    let _ = opv1::decode_packet_exact(data);

    // Strict type parsing is also part of the public surface.
    let _ = opv1::PacketType::try_from(data.first().copied().unwrap_or(0));
});
