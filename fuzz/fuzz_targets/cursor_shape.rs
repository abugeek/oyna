#![no_main]

//! OYN1 cursor messages (`crates/protocol/src/input_udp.rs`).
//!
//! Type 27 (`CursorShape`) carries a host-chosen size, hotspot and a
//! `width * height * 4` pixel body, and type 26 (`CursorUpdate`) names a cached
//! shape. Both reach a platform cursor API, so the CPU must reject a bad size,
//! a hotspot outside the image or a pixel length that disagrees with the
//! declared extent before anything is drawn.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::input_udp::{CursorShape, CursorUpdate};

fuzz_target!(|data: &[u8]| {
    if let Ok(shape) = CursorShape::decode(data) {
        // Touch the geometry and the whole pixel body.
        let mut touched = u64::from(shape.shape_id);
        touched = touched.wrapping_add(u64::from(shape.hotspot_x));
        touched = touched.wrapping_add(u64::from(shape.hotspot_y));
        touched = touched.wrapping_add(u64::from(shape.width) * u64::from(shape.height));
        touched = touched.wrapping_add(u64::from(shape.scale_percent));
        touched = touched.wrapping_add(u64::from(shape.flags));
        touched = touched.wrapping_add(u64::from(shape.x));
        touched = touched.wrapping_add(u64::from(shape.y));
        touched = touched.wrapping_add(shape.pixels.iter().map(|byte| u64::from(*byte)).sum());
        std::hint::black_box(touched);

        // A decoded shape must re-encode with the same validation.
        if let Ok(encoded) = shape.encode() {
            std::hint::black_box(CursorShape::decode(&encoded).is_ok());
        }
    }

    if let Ok(update) = CursorUpdate::decode(data) {
        let touched = u64::from(update.stream_id)
            .wrapping_add(u64::from(update.shape_id))
            .wrapping_add(u64::from(update.x))
            .wrapping_add(u64::from(update.y))
            .wrapping_add(u64::from(update.visible));
        std::hint::black_box(touched);
    }
});
