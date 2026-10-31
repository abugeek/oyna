#![no_main]

use libfuzzer_sys::fuzz_target;
use oyna_transport::PacketHeader;

fuzz_target!(|data: &[u8]| {
    // Parsing must never panic on hostile length fields, FEC shapes, or magic.
    let _ = PacketHeader::parse(data);
});
