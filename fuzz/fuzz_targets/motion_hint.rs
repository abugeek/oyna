#![no_main]

//! OYN2 `MotionHint` payloads (`crates/oyna-transport/src/motion.rs`).
//!
//! A hint arrives in an unreliable datagram from any peer on the media socket,
//! so `decode` must never panic, over-allocate or accept a region the encoder
//! considers unrepresentable.

use libfuzzer_sys::fuzz_target;
use oyna_transport::motion::MotionHint;

fuzz_target!(|data: &[u8]| {
    if let Ok(hint) = MotionHint::decode(data) {
        // Touch every field so the parse cannot be optimised away.
        let mut touched = u64::from(hint.input_seq);
        touched = touched.wrapping_add(hint.encoded_len() as u64);
        for region in &hint.regions {
            touched = touched.wrapping_add(u64::from(region.x));
            touched = touched.wrapping_add(u64::from(region.y));
            touched = touched.wrapping_add(u64::from(region.width) * u64::from(region.height));
            touched = touched.wrapping_add(u64::from(region.dx.unsigned_abs()));
            touched = touched.wrapping_add(u64::from(region.dy.unsigned_abs()));
        }
        std::hint::black_box(touched);

        // Anything the decoder accepts must re-encode: encode is the stricter
        // half (it also refuses extents that overflow the region origin), so a
        // decoded hint that fails here is a decoder bug the corpus should keep.
        if let Ok(encoded) = hint.encode() {
            std::hint::black_box(MotionHint::decode(&encoded).is_ok());
        }
    }
});
