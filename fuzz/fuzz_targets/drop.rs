#![no_main]

//! Hostile input for the Drop messages (OYN1 types 45-50,
//! `crates/protocol/src/drop.rs`).
//!
//! A phone parses these straight off a socket that a nearby stranger may open.
//! The decoders must refuse bad lengths, counts and names without panicking,
//! and whatever they accept must encode back to something they accept.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::{
    DropHello, DropMotion, DropNear, decode_drop_preview, decode_drop_show,
    decode_drop_show_reply, decode_frame_exact, drop_preview_packet, drop_show_packet,
    drop_show_reply_packet,
};

fn body(frame: &[u8]) -> &[u8] {
    decode_frame_exact(frame).expect("an encoded frame decodes").payload
}

fuzz_target!(|data: &[u8]| {
    if let Ok(hello) = DropHello::decode(data) {
        let frame = hello.packet().expect("a decoded hello encodes");
        assert_eq!(body(&frame), data);
    }
    if let Ok(near) = DropNear::decode(data) {
        let frame = near.packet().expect("a decoded near encodes");
        assert_eq!(DropNear::decode(body(&frame)), Ok(near));
    }
    if let Ok(motion) = DropMotion::decode(data) {
        assert_eq!(body(&motion.packet()), data);
    }
    if let Ok(jpeg) = decode_drop_preview(data) {
        assert_eq!(body(&drop_preview_packet(jpeg).expect("encodes")), data);
    }
    if let Ok(port) = decode_drop_show(data) {
        assert_eq!(body(&drop_show_packet(port)), data);
    }
    if let Ok(status) = decode_drop_show_reply(data) {
        let frame = drop_show_reply_packet(status);
        assert_eq!(decode_drop_show_reply(body(&frame)), Ok(status));
    }
});
