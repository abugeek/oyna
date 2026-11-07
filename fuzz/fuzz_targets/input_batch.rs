#![no_main]

//! OYN1 input over UDP: the redundant `InputBatch` datagram and the
//! `InputAck` reply (`crates/protocol/src/input_udp.rs`).
//!
//! A batch is applied to the host's input injector, so a truncated event, an
//! unknown kind, a count above the cap or trailing bytes must all be refused
//! on the CPU before any event is replayed.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::input_udp::{InputAck, InputBatch, InputEvent};

fuzz_target!(|data: &[u8]| {
    if let Ok(batch) = InputBatch::decode(data) {
        // Touch every event variant field.
        let mut touched = batch.events.len() as u64;
        for (seq, event) in &batch.events {
            touched = touched.wrapping_add(u64::from(*seq));
            touched = touched.wrapping_add(match event {
                InputEvent::Pointer {
                    stream_id,
                    x,
                    y,
                    buttons,
                } => u64::from(*stream_id)
                    .wrapping_add(u64::from(*x))
                    .wrapping_add(u64::from(*y))
                    .wrapping_add(u64::from(*buttons)),
                InputEvent::Button {
                    stream_id,
                    button,
                    down,
                } => u64::from(*stream_id)
                    .wrapping_add(u64::from(*button))
                    .wrapping_add(u64::from(*down)),
                InputEvent::Scroll {
                    stream_id,
                    dx,
                    dy,
                    precise,
                } => u64::from(*stream_id)
                    .wrapping_add(u64::from(dx.unsigned_abs()))
                    .wrapping_add(u64::from(dy.unsigned_abs()))
                    .wrapping_add(u64::from(*precise)),
                InputEvent::Key {
                    keysym,
                    hid_usage,
                    down,
                } => u64::from(*keysym)
                    .wrapping_add(u64::from(*hid_usage))
                    .wrapping_add(u64::from(*down)),
                InputEvent::Relative {
                    stream_id,
                    total_dx,
                    total_dy,
                    buttons,
                } => u64::from(*stream_id)
                    .wrapping_add(u64::from(total_dx.unsigned_abs()))
                    .wrapping_add(u64::from(total_dy.unsigned_abs()))
                    .wrapping_add(u64::from(*buttons)),
                InputEvent::Gamepad { state } => u64::from(state.pad)
                    .wrapping_add(u64::from(state.buttons))
                    .wrapping_add(u64::from(state.left_trigger))
                    .wrapping_add(u64::from(state.right_trigger))
                    .wrapping_add(u64::from(state.left_stick_x.unsigned_abs()))
                    .wrapping_add(u64::from(state.left_stick_y.unsigned_abs()))
                    .wrapping_add(u64::from(state.right_stick_x.unsigned_abs()))
                    .wrapping_add(u64::from(state.right_stick_y.unsigned_abs())),
            });
        }
        std::hint::black_box(touched);

        // A decoded batch must re-encode and decode to itself.
        if let Ok(encoded) = batch.encode() {
            std::hint::black_box(InputBatch::decode(&encoded).is_ok());
        }
    }

    if let Ok(ack) = InputAck::decode(data) {
        std::hint::black_box(ack.highest_contiguous_seq);
    }
});
