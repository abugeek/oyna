#![no_main]

//! Hostile input for the file-transfer messages (OYN1 types 20-25,
//! `crates/protocol/src/files/codec.rs`) and the name validator
//! (`crates/protocol/src/files/names.rs`).
//!
//! A host parses these payloads straight off the control connection, so every
//! length and count is attacker-controlled before any transfer is accepted.
//! The codecs must refuse a short, oversized or trailing-byte payload on the
//! CPU, never panic, and an accepted offer must be internally consistent.
//!
//! The same bytes are also offered to [`names::validate`] as a file name: an
//! accepted name is NFC-normalised, so validating it again must return it
//! unchanged. Nothing here sends a packet or touches the disk.

use libfuzzer_sys::fuzz_target;
use oyna_protocol::files::{codec, names};
use oyna_protocol::{FileData, FileDone, FileOffer, FileReply};

fuzz_target!(|data: &[u8]| {
    let mut touched: u64 = 0;

    // fileOffer (type 20). A decoded offer must describe exactly the files it
    // carries, and re-encoding it must reproduce a payload that decodes back to
    // the same offer.
    if let Ok(offer) = FileOffer::decode(data) {
        assert_eq!(
            usize::from(offer.file_count),
            offer.files.len(),
            "file_count must match the decoded file list"
        );
        touched = touched
            .wrapping_add(u64::from(offer.transfer_id))
            .wrapping_add(u64::from(offer.file_count))
            .wrapping_add(offer.total_bytes);

        let mut sum_sizes: u64 = 0;
        let mut accepted = names::AcceptedNames::default();
        for file in &offer.files {
            touched = touched
                .wrapping_add(file.size)
                .wrapping_add(file.name.len() as u64);
            sum_sizes = sum_sizes.wrapping_add(file.size);
            // The offer name is untrusted; the host validates it exactly once.
            // Accepting is optional, but an accepted name must be stable.
            if let Ok(normalised) = names::validate(&file.name) {
                assert_eq!(
                    names::validate(&normalised),
                    Ok(normalised.clone()),
                    "an accepted name must be a fixed point of normalisation"
                );
                std::hint::black_box(names::collides(&[], &normalised));
            }
            // Exercise the per-offer collision path too; a duplicate is an
            // expected error, never a panic.
            let _ = accepted.push(&file.name);
            touched = touched.wrapping_add(accepted.as_slice().len() as u64);
        }
        assert!(
            accepted.as_slice().len() <= offer.files.len(),
            "an offer cannot accept more names than it carries"
        );
        std::hint::black_box(sum_sizes);

        if let Ok(encoded) = offer.encode() {
            assert_eq!(
                FileOffer::decode(&encoded),
                Ok(offer.clone()),
                "an encoded offer must decode back to itself"
            );
        }
    }

    // fileReply (type 21). The length is fixed and a decoded reply re-encodes
    // to the same nine bytes.
    if let Ok(reply) = FileReply::decode(data) {
        touched = touched
            .wrapping_add(u64::from(reply.transfer_id))
            .wrapping_add(u64::from(reply.status))
            .wrapping_add(u64::from(reply.credit));
        assert_eq!(
            reply.encode().as_slice(),
            data,
            "a decoded fileReply re-encodes to the same payload"
        );
    }

    // fileData (type 22). The body is a borrowed view of everything after the
    // fixed header, and it re-encodes byte for byte.
    if let Ok(chunk) = FileData::decode(data) {
        touched = touched
            .wrapping_add(u64::from(chunk.transfer_id))
            .wrapping_add(u64::from(chunk.file_index))
            .wrapping_add(chunk.offset)
            .wrapping_add(chunk.bytes.len() as u64);
        assert_eq!(
            chunk.bytes.len(),
            data.len().saturating_sub(codec::DATA_HEADER_LEN),
            "the fileData body is every byte after the header"
        );
        if let Ok(encoded) = FileData::encode(
            chunk.transfer_id,
            chunk.file_index,
            chunk.offset,
            chunk.bytes,
        ) {
            assert_eq!(
                encoded.as_slice(),
                data,
                "a decoded fileData re-encodes to the same payload"
            );
        }
    }

    // fileCredit (type 23).
    if let Ok((transfer_id, credit)) = codec::decode_credit(data) {
        touched = touched
            .wrapping_add(u64::from(transfer_id))
            .wrapping_add(u64::from(credit));
        assert_eq!(
            codec::credit_payload(transfer_id, credit).as_slice(),
            data,
            "a decoded fileCredit re-encodes to the same payload"
        );
    }

    // fileCancel (type 24). The reason byte is raw on purpose; an unknown value
    // is a value the receiver rejects, not a decode failure.
    if let Ok((transfer_id, reason)) = codec::decode_cancel(data) {
        touched = touched
            .wrapping_add(u64::from(transfer_id))
            .wrapping_add(u64::from(reason));
        std::hint::black_box(codec::CancelReason::from_wire(reason));
    }

    // fileDone (type 25). The status byte is likewise raw.
    if let Ok(done) = FileDone::decode(data) {
        touched = touched
            .wrapping_add(u64::from(done.transfer_id))
            .wrapping_add(u64::from(done.status))
            .wrapping_add(u64::from(done.saved_count));
        std::hint::black_box(codec::DoneStatus::from_wire(done.status));
    }

    // Any file packet's transfer id is readable from the first four bytes so a
    // refused offer can still be answered.
    std::hint::black_box(codec::peek_transfer_id(data));

    // Names. Use the input as a candidate name, once capped at the wire limit
    // so the accepted path is reachable, and once whole so an over-long name
    // exercises the length rule. Lossy UTF-8 keeps every input usable.
    let capped = data
        .get(..data.len().min(names::MAX_NAME_BYTES))
        .unwrap_or(data);
    for candidate_bytes in [capped, data] {
        let candidate = String::from_utf8_lossy(candidate_bytes);
        match names::validate(&candidate) {
            Ok(normalised) => {
                assert_eq!(
                    names::validate(&normalised),
                    Ok(normalised.clone()),
                    "validate must be idempotent on its own output"
                );
                assert!(
                    normalised.len() <= names::MAX_NAME_BYTES,
                    "an accepted name never exceeds the wire limit"
                );
                touched = touched.wrapping_add(normalised.len() as u64);
            }
            Err(error) => {
                // A refusal is a code, not a panic; log-safe by construction.
                touched = touched.wrapping_add(error.code().len() as u64);
            }
        }
    }

    std::hint::black_box(touched);
});
