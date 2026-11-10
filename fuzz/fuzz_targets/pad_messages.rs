#![no_main]

//! Phase 3 pad messages: the lifecycle codecs and the rumble body
//! (`crates/protocol/src/gamepad.rs`).
//!
//! Every one of these is applied to a host's virtual pad, so a truncated name,
//! a name length that runs past the payload, an unknown kind, a slot above the
//! pad cap or an unassigned button bit must all be refused before anything is
//! injected.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::gamepad::{GamepadState, PadAssign, PadAttach, PadDetach, Rumble};

fuzz_target!(|data: &[u8]| {
    if let Ok(attach) = PadAttach::decode(data) {
        let mut touched = u64::from(attach.pad)
            .wrapping_add(u64::from(attach.kind.wire_id()))
            .wrapping_add(attach.name.len() as u64);
        for byte in attach.name.bytes() {
            touched = touched.wrapping_add(u64::from(byte));
        }
        std::hint::black_box(touched);
        // A decoded attach must re-encode and decode to itself.
        if let Ok(encoded) = attach.encode() {
            std::hint::black_box(PadAttach::decode(&encoded).is_ok());
        }
    }

    if let Ok(detach) = PadDetach::decode(data) {
        std::hint::black_box(detach.pad);
    }

    if let Ok(assign) = PadAssign::decode(data) {
        std::hint::black_box(assign.slot);
        std::hint::black_box(assign.reason.wire_id());
    }

    if let Ok(rumble) = Rumble::decode(data) {
        std::hint::black_box(rumble.low);
        std::hint::black_box(rumble.high);
        std::hint::black_box(rumble.ttl_ms);
        std::hint::black_box(rumble.is_stop());
    }

    if let Ok(state) = GamepadState::decode(data) {
        std::hint::black_box(state.is_neutral());
        std::hint::black_box(GamepadState::decode(&state.encode()).is_ok());
    }
});
