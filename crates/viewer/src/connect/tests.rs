#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

#[test]
fn a_single_codec_hello_matches_the_tauri_fifteen_byte_payload() {
    let request = ConnectRequest::new("host", 5901);
    let (desired, mask) = request.codec.hello_codecs();
    let hello = Hello {
        version: 1,
        codec: desired,
        flags: 0,
        width: request.width,
        height: request.height,
        fps: request.fps,
        bitrate_kbps: request.bitrate_kbps,
        quality: request.quality,
        codec_mask: mask,
        udp_port: None,
        udp_session: None,
    };
    let payload = hello.encode_payload();
    // version 1, H.264, no flags, 1920x1080, 60 fps, 20000 kbps, quality 72.
    assert_eq!(
        payload,
        vec![
            0, 1, 1, 0, 0x07, 0x80, 0x04, 0x38, 0, 60, 0, 0, 0x4e, 0x20, 72
        ]
    );
    assert_eq!(hello.packet()[4], oyna_protocol::TYPE_HELLO);
}

#[test]
fn an_offered_set_asks_for_av1_first_and_carries_the_mask() {
    let (desired, mask) = CodecRequest::Offer(CodecSet::ALL).hello_codecs();
    assert_eq!(desired, Codec::Av1.wire_id());
    assert_eq!(mask, Some(0b111));
}

#[test]
fn a_zero_point_size_falls_back_to_the_video_size() {
    assert_eq!(point_extent(0.0, 1280), 1280.0);
    assert_eq!(point_extent(f32::NAN, 720), 720.0);
    assert_eq!(point_extent(2560.4, 1280), 2560.0);
}
