//! Control messages carried over the reliable OynaStream TCP channel.
//!
//! Video and parity datagrams travel over UDP, but NACKs and receiver reports
//! stay on the existing TCP control connection. TCP gives the sender a single
//! ordered place to receive recovery requests and avoids a second NAT-sensitive
//! UDP peer. The datagram itself is loss-tolerant, so an occasional delayed
//! NACK is harmless; a lost NACK is retried by the reassembler's policy.

use thiserror::Error;

use crate::abr::ReceiverReport;
use crate::nack::NackRequest;

/// Maximum number of data-shard indices a single NACK can carry.
pub const MAX_NACK_INDICES: usize = u8::MAX as usize;

/// Wire length of a NACK before its index list.
const NACK_PREFIX_SIZE: usize = 7;
/// Wire length of a receiver report.
const FEEDBACK_SIZE: usize = 6 * 4 + 2 * 2;
/// Extended wire length of a receiver report including delay gradient (OYN2).
/// Wire size of an extended feedback report with delay gradient.
pub const EXTENDED_FEEDBACK_SIZE: usize = FEEDBACK_SIZE + 4;

/// Encodes one NACK payload.
///
/// Layout: `frame_id:u32`, `fec_group_id:u16`, `count:u8`, `indices:u8[count]`.
///
/// # Errors
///
/// Returns an error when the index list is empty or too long for the wire
/// format.
pub fn encode_nack(request: &NackRequest) -> Result<Vec<u8>, ControlError> {
    if request.indices.is_empty() {
        return Err(ControlError::EmptyNack);
    }
    if request.indices.len() > MAX_NACK_INDICES {
        return Err(ControlError::TooManyIndices(request.indices.len()));
    }
    let count = u8::try_from(request.indices.len())
        .map_err(|_| ControlError::TooManyIndices(request.indices.len()))?;
    let mut out = Vec::with_capacity(NACK_PREFIX_SIZE + request.indices.len());
    out.extend_from_slice(&request.frame_id.to_be_bytes());
    out.extend_from_slice(&request.fec_group_id.to_be_bytes());
    out.push(count);
    out.extend_from_slice(&request.indices);
    Ok(out)
}

/// Decodes one NACK payload.
///
/// `pts_us` is not on the wire because the retransmit cache keys by frame,
/// group, and shard index. The returned request carries zero for that field.
///
/// # Errors
///
/// Returns an error for a truncated or inconsistent payload.
pub fn decode_nack(payload: &[u8]) -> Result<NackRequest, ControlError> {
    if payload.len() < NACK_PREFIX_SIZE {
        return Err(ControlError::InvalidLength {
            expected: NACK_PREFIX_SIZE,
            actual: payload.len(),
        });
    }
    let frame_id = read_u32(payload, 0)?;
    let fec_group_id = read_u16(payload, 4)?;
    let count = usize::from(*payload.get(6).ok_or(ControlError::InvalidLength {
        expected: NACK_PREFIX_SIZE,
        actual: payload.len(),
    })?);
    if count == 0 {
        return Err(ControlError::EmptyNack);
    }
    let expected = NACK_PREFIX_SIZE + count;
    if payload.len() != expected {
        return Err(ControlError::InvalidLength {
            expected,
            actual: payload.len(),
        });
    }
    Ok(NackRequest {
        frame_id,
        pts_us: 0,
        fec_group_id,
        indices: payload.get(NACK_PREFIX_SIZE..).unwrap_or_default().to_vec(),
    })
}

/// Encodes one receiver report.
///
/// Layout: six big-endian `u32` counters followed by two `u16` queue depths
/// and a signed `i32` delay gradient in microseconds.
#[must_use]
pub fn encode_feedback(report: &ReceiverReport) -> Vec<u8> {
    let mut out = Vec::with_capacity(EXTENDED_FEEDBACK_SIZE);
    for value in [
        report.received_packets,
        report.lost_packets,
        report.nack_requests,
        report.fec_recovered_packets,
        report.rtt_ms,
        report.arrival_gap_p95_ms,
    ] {
        out.extend_from_slice(&value.to_be_bytes());
    }
    out.extend_from_slice(&report.decode_queue.to_be_bytes());
    out.extend_from_slice(&report.playout_queue.to_be_bytes());
    out.extend_from_slice(&report.delay_gradient_us.to_be_bytes());
    out
}

/// Decodes one receiver report.
///
/// Accepts both 28-byte legacy feedback (defaulting `delay_gradient_us` to 0)
/// and 32-byte extended feedback carrying the delay gradient.
///
/// # Errors
///
/// Returns an error for a truncated payload.
pub fn decode_feedback(payload: &[u8]) -> Result<ReceiverReport, ControlError> {
    if payload.len() < FEEDBACK_SIZE {
        return Err(ControlError::InvalidLength {
            expected: FEEDBACK_SIZE,
            actual: payload.len(),
        });
    }
    let delay_gradient_us = if payload.len() >= EXTENDED_FEEDBACK_SIZE {
        read_i32(payload, 28)?
    } else {
        0
    };
    Ok(ReceiverReport {
        received_packets: read_u32(payload, 0)?,
        lost_packets: read_u32(payload, 4)?,
        nack_requests: read_u32(payload, 8)?,
        fec_recovered_packets: read_u32(payload, 12)?,
        rtt_ms: read_u32(payload, 16)?,
        arrival_gap_p95_ms: read_u32(payload, 20)?,
        decode_queue: read_u16(payload, 24)?,
        playout_queue: read_u16(payload, 26)?,
        delay_gradient_us,
    })
}

fn read_i32(bytes: &[u8], offset: usize) -> Result<i32, ControlError> {
    let quad = bytes
        .get(offset..offset + 4)
        .ok_or(ControlError::InvalidLength {
            expected: offset + 4,
            actual: bytes.len(),
        })?;
    let value: [u8; 4] = quad.try_into().map_err(|_| ControlError::InvalidLength {
        expected: offset + 4,
        actual: bytes.len(),
    })?;
    Ok(i32::from_be_bytes(value))
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, ControlError> {
    let pair = bytes
        .get(offset..offset + 2)
        .ok_or(ControlError::InvalidLength {
            expected: offset + 2,
            actual: bytes.len(),
        })?;
    let first = *pair.first().ok_or(ControlError::InvalidLength {
        expected: offset + 2,
        actual: bytes.len(),
    })?;
    let second = *pair.get(1).ok_or(ControlError::InvalidLength {
        expected: offset + 2,
        actual: bytes.len(),
    })?;
    Ok(u16::from_be_bytes([first, second]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, ControlError> {
    let quad = bytes
        .get(offset..offset + 4)
        .ok_or(ControlError::InvalidLength {
            expected: offset + 4,
            actual: bytes.len(),
        })?;
    let value: [u8; 4] = quad.try_into().map_err(|_| ControlError::InvalidLength {
        expected: offset + 4,
        actual: bytes.len(),
    })?;
    Ok(u32::from_be_bytes(value))
}

/// Control-message framing errors.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ControlError {
    #[error("NACK has no indices")]
    EmptyNack,
    #[error("NACK has too many indices: {0}")]
    TooManyIndices(usize),
    #[error("control payload length {actual} does not match expected {expected}")]
    InvalidLength { expected: usize, actual: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nack_roundtrip() {
        let request = NackRequest {
            frame_id: 0x0102_0304,
            pts_us: 0,
            fec_group_id: 0x0506,
            indices: vec![0, 3, 9],
        };
        let encoded = encode_nack(&request).unwrap();
        assert_eq!(encoded.len(), 10);
        assert_eq!(decode_nack(&encoded).unwrap(), request);
    }

    #[test]
    fn feedback_roundtrip() {
        let report = ReceiverReport {
            received_packets: 1_000,
            lost_packets: 12,
            nack_requests: 4,
            fec_recovered_packets: 2,
            rtt_ms: 8,
            arrival_gap_p95_ms: 7,
            decode_queue: 1,
            playout_queue: 4,
            delay_gradient_us: 1500,
        };
        let encoded = encode_feedback(&report);
        assert_eq!(encoded.len(), EXTENDED_FEEDBACK_SIZE);
        assert_eq!(decode_feedback(&encoded).unwrap(), report);

        // Backward-compatible decode of 28-byte legacy feedback
        let legacy_encoded = encoded.get(..FEEDBACK_SIZE).unwrap();
        let decoded_legacy = decode_feedback(legacy_encoded).unwrap();
        assert_eq!(decoded_legacy.delay_gradient_us, 0);
        assert_eq!(decoded_legacy.received_packets, 1_000);
    }

    #[test]
    fn rejects_truncated_and_empty_messages() {
        assert!(decode_nack(&[0, 0]).is_err());
        assert!(decode_feedback(&[0; 12]).is_err());
        assert!(
            encode_nack(&NackRequest {
                frame_id: 1,
                pts_us: 0,
                fec_group_id: 0,
                indices: vec![],
            })
            .is_err()
        );
    }
}
