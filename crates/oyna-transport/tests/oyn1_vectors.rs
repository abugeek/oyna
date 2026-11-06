//! Drift and decoder tests for the shared OYN1 conformance corpus.

mod vectors;

use std::path::Path;

use oyna_transport::opv1;

#[test]
fn checked_in_vectors_match_the_generator() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/oyn1-vectors.json");
    let checked_in = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let checked_in = checked_in.replace("\r\n", "\n");
    assert_eq!(
        checked_in,
        vectors::render(),
        "tests/conformance/oyn1-vectors.json is stale; run \
         `cargo run -p oyna-transport --example gen_oyn1_vectors`"
    );
}

#[test]
fn every_vector_matches_its_expected_result() {
    for vector in vectors::vectors() {
        match vector.expected {
            vectors::Expected::Decoded {
                kind,
                flags,
                reserved,
                sequence,
                payload_len,
                consumed,
            } => {
                let packet = opv1::decode_packet(&vector.bytes)
                    .unwrap_or_else(|error| panic!("{}: {error}", vector.name));
                assert_eq!(packet.header.kind, kind, "{} type", vector.name);
                assert_eq!(packet.header.flags, flags, "{} flags", vector.name);
                assert_eq!(packet.header.reserved, reserved, "{} reserved", vector.name);
                assert_eq!(packet.header.sequence, sequence, "{} sequence", vector.name);
                assert_eq!(
                    packet.header.payload_len, payload_len,
                    "{} payload_len",
                    vector.name
                );
                assert_eq!(packet.consumed, consumed, "{} consumed", vector.name);
                assert_eq!(
                    packet.payload.len(),
                    usize::try_from(payload_len).expect("payload length fits"),
                    "{} payload bytes",
                    vector.name
                );
            }
            vectors::Expected::Error(code) => {
                let error =
                    opv1::decode_packet(&vector.bytes).expect_err("invalid vector must not decode");
                assert_eq!(error.code(), code, "{} error code", vector.name);
            }
        }
    }
}

#[test]
fn vector_names_are_unique() {
    let mut names = std::collections::HashSet::new();
    for vector in vectors::vectors() {
        assert!(
            names.insert(vector.name),
            "duplicate vector {}",
            vector.name
        );
    }
}

#[test]
fn checked_in_json_entries_carry_version_and_description() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/oyn1-vectors.json");
    let text = std::fs::read_to_string(&path).expect("checked-in vectors exist");
    let entries: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
    let entries = entries.as_array().expect("top-level array");
    assert!(!entries.is_empty(), "the corpus is not empty");
    for entry in entries {
        assert_eq!(
            entry.get("version").and_then(serde_json::Value::as_u64),
            Some(1)
        );
        assert!(
            entry
                .get("description")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|description| !description.is_empty())
        );
        let hex = entry
            .get("hex")
            .and_then(serde_json::Value::as_str)
            .expect("hex string");
        assert!(
            hex.bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "{} has non-lower-case hex",
            entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("<unnamed>")
        );
        assert!(
            entry.get("decoded").is_some() ^ entry.get("error").is_some(),
            "entry must have exactly one of decoded/error"
        );
    }
}
