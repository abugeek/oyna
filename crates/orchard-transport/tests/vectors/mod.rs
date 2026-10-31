//! Shared OPV1 conformance-vector builder.
//!
//! The example `gen_opv1_vectors` and the drift test include this module with
//! `#[path]`, so the checked-in JSON and the decoder test can never disagree
//! about what was generated.

use orchardpane_transport::opv1::{HEADER_SIZE, MAGIC, PacketType};
use serde_json::{Map, Value, json};

/// Expected result for one vector.
#[derive(Clone, Copy)]
pub(crate) enum Expected {
    Decoded {
        kind: PacketType,
        flags: u8,
        reserved: u16,
        sequence: u32,
        payload_len: u32,
        consumed: usize,
    },
    Error(&'static str),
}

/// One conformance vector.
pub(crate) struct Vector {
    pub name: &'static str,
    pub description: &'static str,
    pub bytes: Vec<u8>,
    pub expected: Expected,
}

/// Render the checked-in JSON file, including a trailing newline.
pub(crate) fn render() -> String {
    let entries: Vec<Value> = vectors().iter().map(to_json).collect();
    let mut text = serde_json::to_string_pretty(&entries)
        .unwrap_or_else(|error| format!("serialization error: {error}"));
    text.push('\n');
    text
}

/// Every vector, in stable order.
pub(crate) fn vectors() -> Vec<Vector> {
    let mut out = Vec::new();

    // every packet type
    out.push(valid(
        "hello_full",
        "hello with quality, OPV2 fields, and codec mask",
        simple(PacketType::Hello, 0, &hello_full()),
    ));
    out.push(valid(
        "hello_legacy_14",
        "oldest 14-byte hello: no quality byte and no codec mask",
        simple(PacketType::Hello, 0, &hello_legacy()),
    ));
    out.push(valid(
        "helloAck_25",
        "successful helloAck with OPV2 transport and uplink flags",
        simple(PacketType::HelloAck, 0, &hello_ack(false)),
    ));
    out.push(valid(
        "helloAck_41_with_nonce",
        "helloAck with the 16-byte per-session key nonce",
        simple(PacketType::HelloAck, 0, &hello_ack(true)),
    ));
    out.push(valid(
        "video_keyframe",
        "video packet with a keyframe flag and Annex-B prefix",
        frame(
            PacketType::Video,
            1,
            0,
            0,
            &video_payload(1_234_567, true, &[0, 0, 0, 1, 0x67, 0x42]),
        ),
    ));
    out.push(valid(
        "video_u64_max_pts",
        "video PTS at u64::MAX, encoded as a JSON decimal string",
        frame(
            PacketType::Video,
            0,
            0,
            0,
            &video_payload(u64::MAX, false, &[0, 0, 0, 1]),
        ),
    ));
    out.push(valid(
        "mouse_absolute_down",
        "absolute mouse down at (100, 200), left button",
        simple(PacketType::Mouse, 0, &mouse_payload(100, 200, 1, 1, 0, 0)),
    ));
    out.push(valid(
        "mouse_relative",
        "relative mouse move with signed deltas -120 and -16",
        simple(
            PacketType::Mouse,
            0,
            &mouse_payload(0xff88, 0xfff0, 0, 4, 0, 0),
        ),
    ));
    out.push(valid(
        "key_down",
        "key down with the Shift_L X11 keysym",
        simple(PacketType::Key, 0, &[1, 0, 0x00, 0x00, 0xff, 0xe1]),
    ));
    out.push(valid(
        "control_request_keyframe",
        "control 1 with no value byte",
        simple(PacketType::Control, 0, &[1]),
    ));
    out.push(valid(
        "ping_full",
        "8-byte client send timestamp",
        simple(PacketType::Ping, 0, &0x0123_4567_89ab_cdefu64.to_be_bytes()),
    ));
    out.push(valid(
        "ping_empty",
        "empty ping: the host treats the missing timestamp as 0",
        simple(PacketType::Ping, 0, &[]),
    ));
    out.push(valid(
        "pong_full",
        "24-byte pong with client and both host timestamps",
        simple(PacketType::Pong, 0, &pong_payload(1, 2, 3)),
    ));
    out.push(valid(
        "nack",
        "three data-shard indices",
        simple(PacketType::Nack, 0, &nack_payload(&[0, 2, 5])),
    ));
    out.push(valid(
        "feedback",
        "28-byte receiver report",
        simple(PacketType::Feedback, 0, &feedback_payload()),
    ));
    out.push(valid(
        "timing",
        "24-byte timing sample with u64 host timestamps",
        simple(PacketType::Timing, 0, &timing_payload()),
    ));
    out.push(valid(
        "timing_with_stages",
        "80-byte timing sample with per-frame host stages and the one-second window",
        simple(PacketType::Timing, 0, &timing_stages_payload()),
    ));
    out.push(valid(
        "capabilities",
        "capabilities JSON",
        simple(
            PacketType::Capabilities,
            0,
            capabilities_payload().as_bytes(),
        ),
    ));
    out.push(valid(
        "audio_pcm",
        "PCM audio header plus two stereo frames",
        simple(
            PacketType::Audio,
            0,
            &audio_pcm_payload(1_000_000, &[1, 0, 2, 0, 3, 0, 4, 0]),
        ),
    ));
    out.push(valid(
        "audio_opus",
        "Opus audio with two length-prefixed packets",
        simple(PacketType::Audio, 0, &audio_opus_payload()),
    ));
    out.push(valid(
        "clipboard_utf8",
        "UTF-8 clipboard text with a multi-byte scalar",
        simple(PacketType::Clipboard, 0, "hello ✓".as_bytes()),
    ));
    out.push(valid(
        "notice_2049",
        "notice one byte above the 2048-byte interoperable maximum",
        simple(PacketType::Notice, 0, &vec![b'a'; 2049]),
    ));
    out.push(valid(
        "gamepad",
        "13-byte gamepad state with signed stick extremes",
        simple(PacketType::Gamepad, 0, &gamepad_payload()),
    ));
    out.push(valid(
        "unknown_type_17",
        "unassigned type 17 is forwarded by framing, not rejected",
        simple(PacketType::Unknown(17), 0, &[0xaa, 0xbb, 0xcc]),
    ));

    // disagreement coverage
    out.push(valid(
        "header_reserved_nonzero",
        "D-02: non-zero header reserved bytes must be ignored",
        frame(
            PacketType::Video,
            0,
            0xbeef,
            0,
            &video_payload(1, false, &[0]),
        ),
    ));
    out.push(valid(
        "hello_codec_mask_tcp",
        "D-06: codec mask at offset 15 without OPV2 fields",
        simple(PacketType::Hello, 0, &hello_mask_tcp()),
    ));
    out.push(valid(
        "hello_codec_mask_udp",
        "D-06: codec mask at offset 21 with OPV2 fields",
        simple(PacketType::Hello, 0, &hello_full()),
    ));
    out.push(valid(
        "hello_payload_4097",
        "D-05: 4097-byte hello is valid framing but above the Mac host payload cap",
        simple(PacketType::Hello, 0, &vec![0u8; 4097]),
    ));
    out.push(valid(
        "hello_ack_9",
        "D-07: 9-byte helloAck is framing-valid but below every client minimum",
        simple(PacketType::HelloAck, 0, &prefix(&hello_ack(false), 9)),
    ));
    out.push(valid(
        "hello_ack_21",
        "D-07: legacy 21-byte helloAck through the input-space byte",
        simple(PacketType::HelloAck, 0, &prefix(&hello_ack(false), 21)),
    ));
    out.push(valid(
        "hello_ack_24",
        "D-07: legacy 24-byte helloAck without uplink flags",
        simple(PacketType::HelloAck, 0, &prefix(&hello_ack(false), 24)),
    ));
    out.push(valid(
        "mouse_unknown_action",
        "D-08: action 7 is unknown and must be ignored, not fatal",
        simple(PacketType::Mouse, 0, &mouse_payload(10, 20, 0, 7, 0, 0)),
    ));
    out.push(valid(
        "control_unknown_command",
        "D-09: command 99 with a value must be ignored",
        simple(PacketType::Control, 0, &[99, 0, 0, 0, 42]),
    ));
    out.push(valid(
        "nack_trailing_byte",
        "D-10: NACK with one byte after the declared index list",
        simple(PacketType::Nack, 0, &{
            let mut payload = nack_payload(&[0, 2, 5]);
            payload.push(0xaa);
            payload
        }),
    ));
    out.push(valid(
        "pong_short",
        "D-13: 8-byte pong is short; clients ignore it rather than closing",
        simple(PacketType::Pong, 0, &1u64.to_be_bytes()),
    ));
    out.push(valid(
        "audio_empty_pcm",
        "D-14: 16-byte audio header with no PCM body",
        simple(PacketType::Audio, 0, &audio_pcm_payload(7, &[])),
    ));
    out.push(valid(
        "sequence_u32_max",
        "D-16: sequence wraps; receivers ignore u32::MAX",
        frame(PacketType::Ping, 0, 0, u32::MAX, &9u64.to_be_bytes()),
    ));

    // boundaries and framing
    out.push(valid(
        "trailing_byte_after_packet",
        "D-17: three bytes after the declared frame; consumed stops at the frame",
        {
            let mut bytes = simple(PacketType::Video, 0, &video_payload(5, false, &[1]));
            bytes.extend_from_slice(&[0xde, 0xad, 0xbe]);
            bytes
        },
    ));
    out.push(valid(
        "two_packets_one_buffer",
        "D-17: ping followed by pong in one buffer",
        {
            let mut bytes = simple(PacketType::Ping, 0, &7u64.to_be_bytes());
            bytes.extend_from_slice(&simple(PacketType::Pong, 0, &pong_payload(7, 8, 9)));
            bytes
        },
    ));
    out.push(invalid(
        "bad_magic",
        "first byte changed from O to X",
        {
            let mut bytes = simple(PacketType::Ping, 0, &[0; 8]);
            if let Some(first) = bytes.first_mut() {
                *first = b'X';
            }
            bytes
        },
        "bad_magic",
    ));
    out.push(invalid(
        "truncated_header_0",
        "empty buffer",
        Vec::new(),
        "truncated",
    ));
    out.push(invalid(
        "truncated_header_15",
        "one byte short of the header",
        prefix(&simple(PacketType::Ping, 0, &[0; 8]), 15),
        "truncated",
    ));
    out.push(invalid(
        "truncated_payload",
        "header declares four payload bytes but only two follow",
        {
            let mut bytes = header_only(3, 0, 0, 0, 4);
            bytes.extend_from_slice(&[1, 2]);
            bytes
        },
        "truncated",
    ));
    out.push(invalid(
        "length_exceeds_max",
        "declared length is 16 MiB + 1",
        header_only(3, 0, 0, 0, 16 * 1024 * 1024 + 1),
        "length_exceeds_max",
    ));
    out.push(invalid(
        "exact_max_truncated",
        "declared length is exactly 16 MiB but no payload follows",
        header_only(3, 0, 0, 0, 16 * 1024 * 1024),
        "truncated",
    ));

    out
}

fn to_json(vector: &Vector) -> Value {
    let hex = to_hex(&vector.bytes);
    match vector.expected {
        Expected::Decoded {
            kind,
            flags,
            reserved,
            sequence,
            payload_len,
            consumed,
        } => {
            let payload = vector.bytes.get(HEADER_SIZE..consumed).unwrap_or_default();
            json!({
                "name": vector.name,
                "description": vector.description,
                "version": 1,
                "hex": hex,
                "decoded": {
                    "type": kind.name(),
                    "type_id": kind.wire_id(),
                    "flags": flags,
                    "reserved": reserved,
                    "sequence": sequence,
                    "payload_len": payload_len,
                    "payload_hex": to_hex(payload),
                    "consumed": consumed,
                    "u64_fields": u64_fields(kind, payload),
                }
            })
        }
        Expected::Error(code) => json!({
            "name": vector.name,
            "description": vector.description,
            "version": 1,
            "hex": hex,
            "error": code,
        }),
    }
}

fn u64_fields(kind: PacketType, payload: &[u8]) -> Value {
    let mut fields = Map::new();
    match kind {
        PacketType::Video | PacketType::Audio => {
            insert_u64(&mut fields, payload, 0, "pts_us");
        }
        PacketType::Ping => insert_u64(&mut fields, payload, 0, "client_send_us"),
        PacketType::Pong => {
            insert_u64(&mut fields, payload, 0, "client_send_us");
            insert_u64(&mut fields, payload, 8, "host_recv_us");
            insert_u64(&mut fields, payload, 16, "host_send_us");
        }
        PacketType::Timing => {
            insert_u64(&mut fields, payload, 4, "capture_host_us");
            insert_u64(&mut fields, payload, 12, "send_host_us");
        }
        _ => {}
    }
    Value::Object(fields)
}

fn insert_u64(fields: &mut Map<String, Value>, payload: &[u8], offset: usize, name: &str) {
    if let Some(value) = be_u64(payload, offset) {
        fields.insert(name.to_string(), Value::String(value.to_string()));
    }
}

fn be_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    let slice = bytes.get(offset..end)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

fn valid(name: &'static str, description: &'static str, bytes: Vec<u8>) -> Vector {
    let payload_len = read_u32(&bytes, 12).unwrap_or(0);
    let consumed = HEADER_SIZE.saturating_add(usize::try_from(payload_len).unwrap_or(0));
    Vector {
        name,
        description,
        expected: Expected::Decoded {
            kind: bytes
                .get(4)
                .copied()
                .map_or(PacketType::Unknown(0), PacketType::from_wire),
            flags: bytes.get(5).copied().unwrap_or(0),
            reserved: read_u16(&bytes, 6).unwrap_or(0),
            sequence: read_u32(&bytes, 8).unwrap_or(0),
            payload_len,
            consumed,
        },
        bytes,
    }
}

fn invalid(
    name: &'static str,
    description: &'static str,
    bytes: Vec<u8>,
    code: &'static str,
) -> Vector {
    Vector {
        name,
        description,
        bytes,
        expected: Expected::Error(code),
    }
}

fn simple(kind: PacketType, flags: u8, payload: &[u8]) -> Vec<u8> {
    frame(kind, flags, 0, 0, payload)
}

fn frame(kind: PacketType, flags: u8, reserved: u16, sequence: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER_SIZE.saturating_add(payload.len()));
    bytes.extend_from_slice(&MAGIC);
    bytes.push(kind.wire_id());
    bytes.push(flags);
    bytes.extend_from_slice(&reserved.to_be_bytes());
    bytes.extend_from_slice(&sequence.to_be_bytes());
    bytes.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    bytes.extend_from_slice(payload);
    bytes
}

fn read_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    let value: [u8; 2] = slice.try_into().ok()?;
    Some(u16::from_be_bytes(value))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    let value: [u8; 4] = slice.try_into().ok()?;
    Some(u32::from_be_bytes(value))
}

fn header_only(kind: u8, flags: u8, reserved: u16, sequence: u32, payload_len: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(16);
    bytes.extend_from_slice(&MAGIC);
    bytes.push(kind);
    bytes.push(flags);
    bytes.extend_from_slice(&reserved.to_be_bytes());
    bytes.extend_from_slice(&sequence.to_be_bytes());
    bytes.extend_from_slice(&payload_len.to_be_bytes());
    bytes
}

fn hello_legacy() -> Vec<u8> {
    let mut payload = Vec::with_capacity(22);
    payload.extend_from_slice(&1u16.to_be_bytes());
    payload.push(3);
    payload.push(0);
    payload.extend_from_slice(&2560u16.to_be_bytes());
    payload.extend_from_slice(&1440u16.to_be_bytes());
    payload.extend_from_slice(&120u16.to_be_bytes());
    payload.extend_from_slice(&80_000u32.to_be_bytes());
    payload
}

fn hello_full() -> Vec<u8> {
    let mut payload = hello_legacy();
    // Flag bit 1 (request OPV2 UDP) must be set, or the UDP fields and mask are not parsed.
    if let Some(flags) = payload.get_mut(3) {
        *flags |= 0b10;
    }
    payload.push(75);
    payload.extend_from_slice(&42_000u16.to_be_bytes());
    payload.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    payload.push(0b101);
    payload
}

fn hello_mask_tcp() -> Vec<u8> {
    let mut payload = hello_legacy();
    payload.push(0);
    payload.push(0b110);
    payload
}

fn hello_ack(with_nonce: bool) -> Vec<u8> {
    let mut payload = Vec::with_capacity(41);
    payload.push(0);
    payload.push(2);
    payload.extend_from_slice(&1920u16.to_be_bytes());
    payload.extend_from_slice(&1080u16.to_be_bytes());
    payload.extend_from_slice(&60u16.to_be_bytes());
    payload.extend_from_slice(&0x0102_0304u32.to_be_bytes());
    payload.extend_from_slice(&1920.0f32.to_be_bytes());
    payload.extend_from_slice(&1080.0f32.to_be_bytes());
    payload.push(1);
    payload.push(1);
    payload.extend_from_slice(&42_000u16.to_be_bytes());
    payload.push(0b11);
    if with_nonce {
        payload.extend_from_slice(&[0x11; 16]);
    }
    payload
}

fn video_payload(pts_us: u64, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12 + data.len());
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.push(u8::from(keyframe));
    payload.extend_from_slice(&[0, 0, 0]);
    payload.extend_from_slice(data);
    payload
}

fn mouse_payload(x: u16, y: u16, buttons: u8, action: u8, scroll_x: i16, scroll_y: i16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&scroll_x.to_be_bytes());
    payload.extend_from_slice(&scroll_y.to_be_bytes());
    payload
}

fn pong_payload(client_send_us: u64, host_recv_us: u64, host_send_us: u64) -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&client_send_us.to_be_bytes());
    payload.extend_from_slice(&host_recv_us.to_be_bytes());
    payload.extend_from_slice(&host_send_us.to_be_bytes());
    payload
}

fn nack_payload(indices: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(7 + indices.len());
    payload.extend_from_slice(&7u32.to_be_bytes());
    payload.extend_from_slice(&2u16.to_be_bytes());
    payload.push(u8::try_from(indices.len()).unwrap_or(u8::MAX));
    payload.extend_from_slice(indices);
    payload
}

fn feedback_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(28);
    for value in [1u32, 2, 3, 4, 5, 6] {
        payload.extend_from_slice(&value.to_be_bytes());
    }
    payload.extend_from_slice(&7u16.to_be_bytes());
    payload.extend_from_slice(&8u16.to_be_bytes());
    payload
}

fn timing_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&1_000u32.to_be_bytes());
    payload.extend_from_slice(&2_000_000u64.to_be_bytes());
    payload.extend_from_slice(&3_000_000u64.to_be_bytes());
    payload.extend_from_slice(&250u32.to_be_bytes());
    payload
}

fn timing_stages_payload() -> Vec<u8> {
    let mut payload = timing_payload();
    payload.extend_from_slice(&900u32.to_be_bytes());
    payload.extend_from_slice(&3_500u32.to_be_bytes());
    payload.extend_from_slice(&120u32.to_be_bytes());
    payload.extend_from_slice(&0u32.to_be_bytes());
    for stage in [
        [1_000u32, 1_100, 1_200],
        [4_000, 4_300, 4_400],
        [200, 220, 240],
    ] {
        for percentile in stage {
            payload.extend_from_slice(&percentile.to_be_bytes());
        }
    }
    payload.extend_from_slice(&58u32.to_be_bytes());
    payload
}

fn capabilities_payload() -> &'static str {
    r#"{"version":1,"audio":true,"audioCodecs":["pcm","opus"],"clipboard":true,"displays":[],"frameRateControl":true,"heartbeat":true}"#
}

fn audio_pcm_payload(pts_us: u64, pcm: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(16 + pcm.len());
    payload.extend_from_slice(&pts_us.to_be_bytes());
    payload.extend_from_slice(&48_000u32.to_be_bytes());
    payload.push(2);
    payload.push(1);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(pcm);
    payload
}

fn audio_opus_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(24);
    payload.extend_from_slice(&1_000u64.to_be_bytes());
    payload.extend_from_slice(&48_000u32.to_be_bytes());
    payload.push(2);
    payload.push(2);
    payload.extend_from_slice(&960u16.to_be_bytes());
    for frame in [&[0xfc, 1, 2][..], &[0xfc][..]] {
        let len = u16::try_from(frame.len()).unwrap_or(u16::MAX);
        payload.extend_from_slice(&len.to_be_bytes());
        payload.extend_from_slice(frame);
    }
    payload
}

fn gamepad_payload() -> Vec<u8> {
    let mut payload = Vec::with_capacity(13);
    payload.push(1);
    payload.extend_from_slice(&0x8001u16.to_be_bytes());
    payload.push(128);
    payload.push(255);
    payload.extend_from_slice(&(-12345i16).to_be_bytes());
    payload.extend_from_slice(&23456i16.to_be_bytes());
    payload.extend_from_slice(&32000i16.to_be_bytes());
    payload.extend_from_slice(&(-32000i16).to_be_bytes());
    payload
}

fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        let byte = *byte;
        let high = usize::from(byte >> 4);
        let low = usize::from(byte & 0x0f);
        out.push(char::from(*HEX.get(high).unwrap_or(&b'0')));
        out.push(char::from(*HEX.get(low).unwrap_or(&b'0')));
    }
    out
}

fn prefix(bytes: &[u8], length: usize) -> Vec<u8> {
    bytes.get(..length).unwrap_or_default().to_vec()
}
