//! Golden-vector runner for the checked-in OYN1 conformance corpus.
//!
//! Every valid entry is decoded as a frame, compared field by field, and
//! re-encoded from the decoded header and payload. The re-encoded bytes must
//! equal the corpus bytes exactly. Error entries must fail with the documented
//! stable code. The corpus itself lives at the repository root, next to the
//! Swift and Kotlin copies, so all three implementations can run the same file.

// The corpus helpers below are test scaffolding, not `#[test]` bodies, so the
// workspace `allow-*-in-tests` settings do not cover them.
#![allow(clippy::panic, clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use oyna_protocol::{
    HEADER_SIZE, ProtocolError, decode_frame, encode_frame_with_header, encode_hex,
};
use serde_json::Value;

fn corpus() -> Vec<Value> {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/oyn1-vectors.json");
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let entries: Value = serde_json::from_str(&text).expect("valid corpus JSON");
    entries.as_array().expect("top-level array").clone()
}

fn field_u64(entry: &Value, name: &str) -> u64 {
    entry
        .get(name)
        .and_then(Value::as_u64)
        .unwrap_or_else(|| panic!("{name} is an unsigned integer"))
}

fn field_str<'a>(entry: &'a Value, name: &str) -> &'a str {
    entry
        .get(name)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{name} is a string"))
}

#[test]
fn corpus_is_not_empty_and_every_entry_is_well_formed() {
    let entries = corpus();
    assert!(!entries.is_empty(), "the corpus is not empty");
    let mut names = std::collections::HashSet::new();
    for entry in &entries {
        let name = field_str(entry, "name");
        assert!(names.insert(name), "duplicate vector name {name}");
        assert_eq!(field_u64(entry, "version"), 1, "version");
        assert!(
            !field_str(entry, "description").is_empty(),
            "description is not empty"
        );
        let hex = field_str(entry, "hex");
        assert!(
            hex.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "{name} has non-lower-case hex"
        );
        assert!(
            entry.get("decoded").is_some() ^ entry.get("error").is_some(),
            "entry must have exactly one of decoded/error"
        );
    }
}

#[test]
fn every_check_in_vector_roundtrips_byte_for_byte() {
    for entry in corpus() {
        let name = field_str(&entry, "name");
        let bytes =
            oyna_protocol::decode_hex(field_str(&entry, "hex")).expect("corpus hex is valid");

        let Some(decoded) = entry.get("decoded") else {
            let expected = field_str(&entry, "error");
            let error = decode_frame(&bytes).expect_err("invalid vector must not decode");
            assert_eq!(error.code(), expected, "{name} error code");
            continue;
        };

        let frame = decode_frame(&bytes).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            u64::from(frame.header.raw_type),
            field_u64(decoded, "type_id"),
            "{name} type"
        );
        assert_eq!(
            u64::from(frame.header.flags),
            field_u64(decoded, "flags"),
            "{name} flags"
        );
        assert_eq!(
            u64::from(frame.header.reserved),
            field_u64(decoded, "reserved"),
            "{name} reserved"
        );
        assert_eq!(
            u64::from(frame.header.sequence),
            field_u64(decoded, "sequence"),
            "{name} sequence"
        );
        assert_eq!(
            u64::from(frame.header.payload_len),
            field_u64(decoded, "payload_len"),
            "{name} payload_len"
        );
        assert_eq!(
            u64::try_from(frame.consumed).expect("consumed fits"),
            field_u64(decoded, "consumed"),
            "{name} consumed"
        );
        assert_eq!(
            encode_hex(frame.payload),
            field_str(decoded, "payload_hex"),
            "{name} payload"
        );
        let reencoded =
            encode_frame_with_header(frame.header, frame.payload).expect("re-encode frame");
        assert_eq!(
            encode_hex(&reencoded),
            encode_hex(&bytes[..frame.consumed]),
            "{name} re-encoded bytes"
        );
        assert_eq!(
            reencoded,
            bytes[..frame.consumed],
            "{name} re-encoded raw bytes"
        );
    }
}

#[test]
fn concatenated_vectors_decode_to_the_whole_buffer() {
    for entry in corpus() {
        if entry.get("decoded").is_none() {
            continue;
        }
        let bytes = oyna_protocol::decode_hex(field_str(&entry, "hex")).unwrap_or_default();
        let mut offset = 0;
        let mut encoded = Vec::new();
        while bytes.len() - offset >= HEADER_SIZE {
            let frame = decode_frame(&bytes[offset..])
                .unwrap_or_else(|error| panic!("{}: {error}", field_str(&entry, "name")));
            encoded.extend_from_slice(
                &encode_frame_with_header(frame.header, frame.payload).expect("re-encode"),
            );
            offset += frame.consumed;
        }
        assert_eq!(
            encoded,
            bytes[..offset],
            "{} sequential frames",
            field_str(&entry, "name")
        );
    }
}

#[test]
fn truncated_frames_are_rejected_at_every_prefix() {
    let frame = oyna_protocol::encode_frame(oyna_protocol::PacketType::Ping, 0, &[7; 8])
        .expect("encode ping");
    for length in 0..frame.len() {
        assert!(
            matches!(
                decode_frame(&frame[..length]),
                Err(ProtocolError::Truncated { .. })
            ),
            "prefix {length} must be truncated"
        );
    }
}

#[test]
fn oversized_declared_length_is_rejected_before_allocation() {
    let mut header = [0u8; HEADER_SIZE];
    header[..4].copy_from_slice(b"OYN1");
    header[4] = 3;
    header[12..].copy_from_slice(&(16 * 1024 * 1024 + 1u32).to_be_bytes());
    assert!(matches!(
        decode_frame(&header),
        Err(ProtocolError::LengthExceedsMax(_))
    ));
}

#[test]
fn unknown_packet_types_are_rejected_only_by_the_strict_parser() {
    let frame = oyna_protocol::encode_frame_raw(0xfe, 0, &[1, 2, 3]).expect("encode");
    let decoded = decode_frame(&frame).expect("framing forwards unknown types");
    assert_eq!(decoded.header.raw_type, 0xfe);
    assert_eq!(
        decoded.header.packet_type(),
        Err(ProtocolError::UnknownType(0xfe))
    );
}
