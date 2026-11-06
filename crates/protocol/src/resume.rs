//! Fast resume token codecs (Phase 2 D8 / SC2).
//!
//! A host issues a 32-byte resumption token on connect ([`resume_token_packet`]).
//! After a network drop, the viewer opens a resumed TLS connection and sends
//! [`ResumeRequest`] with that token instead of a full hello.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Length of the random resumption token in bytes.
pub const RESUME_TOKEN_LEN: usize = 32;

/// Encode a complete `resumeToken` packet from the host.
#[must_use]
pub fn resume_token_packet(token: &[u8; RESUME_TOKEN_LEN]) -> Vec<u8> {
    packet(PacketType::ResumeToken.wire_id(), 0, token)
}

/// Decode a 32-byte `resumeToken` payload.
///
/// # Errors
///
/// Returns [`ProtocolError::PayloadTooShort`] if `payload` is shorter than 32 bytes.
pub fn decode_resume_token(payload: &[u8]) -> Result<[u8; RESUME_TOKEN_LEN], ProtocolError> {
    if payload.len() < RESUME_TOKEN_LEN {
        return Err(ProtocolError::PayloadTooShort {
            kind: "resumeToken",
            needed: RESUME_TOKEN_LEN,
            actual: payload.len(),
        });
    }
    let mut token = [0u8; RESUME_TOKEN_LEN];
    token.copy_from_slice(&payload[..RESUME_TOKEN_LEN]);
    Ok(token)
}

/// Resumption request sent by a viewer returning to a dropped session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResumeRequest {
    pub token: [u8; RESUME_TOKEN_LEN],
    pub flags: u8,
    pub udp_port: Option<u16>,
    pub udp_session: Option<u32>,
}

impl ResumeRequest {
    /// Minimum size: 32 bytes token + 1 byte flags = 33 bytes.
    pub const MIN_LEN: usize = RESUME_TOKEN_LEN + 1;

    /// Parse a `resume` payload.
    ///
    /// # Errors
    ///
    /// Returns [`ProtocolError::PayloadTooShort`] if `payload` is shorter than 33 bytes,
    /// or if the UDP flag bit is set but trailing port/session fields are missing.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < Self::MIN_LEN {
            return Err(ProtocolError::PayloadTooShort {
                kind: "resume",
                needed: Self::MIN_LEN,
                actual: payload.len(),
            });
        }
        let mut token = [0u8; RESUME_TOKEN_LEN];
        token.copy_from_slice(&payload[..RESUME_TOKEN_LEN]);
        let flags = payload[RESUME_TOKEN_LEN];

        let has_udp = (flags & crate::capabilities::HELLO_FLAG_UDP) != 0;
        let (udp_port, udp_session) = if has_udp {
            if payload.len() < Self::MIN_LEN + 6 {
                return Err(ProtocolError::PayloadTooShort {
                    kind: "resume UDP fields",
                    needed: Self::MIN_LEN + 6,
                    actual: payload.len(),
                });
            }
            let port_bytes: [u8; 2] = payload[Self::MIN_LEN..Self::MIN_LEN + 2]
                .try_into()
                .map_err(|_| ProtocolError::InvalidPayload { kind: "resume" })?;
            let port = u16::from_be_bytes(port_bytes);
            let sess_bytes: [u8; 4] = payload[Self::MIN_LEN + 2..Self::MIN_LEN + 6]
                .try_into()
                .map_err(|_| ProtocolError::InvalidPayload { kind: "resume" })?;
            let session = u32::from_be_bytes(sess_bytes);
            (Some(port), Some(session))
        } else {
            (None, None)
        };

        Ok(Self {
            token,
            flags,
            udp_port,
            udp_session,
        })
    }

    /// Encode the payload for this resumption request.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(Self::MIN_LEN + 6);
        payload.extend_from_slice(&self.token);
        payload.push(self.flags);
        if let (Some(port), Some(session)) = (self.udp_port, self.udp_session) {
            payload.extend_from_slice(&port.to_be_bytes());
            payload.extend_from_slice(&session.to_be_bytes());
        }
        payload
    }

    /// Encode a complete `resume` packet.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::Resume.wire_id(), 0, &self.encode())
    }
}

/// Encode a complete `resume` packet from token and optional UDP fields.
#[must_use]
pub fn resume_packet(
    token: &[u8; RESUME_TOKEN_LEN],
    flags: u8,
    udp_port: Option<u16>,
    udp_session: Option<u32>,
) -> Vec<u8> {
    ResumeRequest {
        token: *token,
        flags,
        udp_port,
        udp_session,
    }
    .packet()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_resume_token_round_trip() {
        let token = [42u8; RESUME_TOKEN_LEN];
        let packet = resume_token_packet(&token);
        assert_eq!(packet[4], PacketType::ResumeToken.wire_id());
        let decoded = decode_resume_token(&packet[crate::header::HEADER_SIZE..]).unwrap();
        assert_eq!(decoded, token);
    }

    #[test]
    fn test_resume_request_round_trip_no_udp() {
        let token = [7u8; RESUME_TOKEN_LEN];
        let req = ResumeRequest {
            token,
            flags: 0,
            udp_port: None,
            udp_session: None,
        };
        let packet = req.packet();
        assert_eq!(packet[4], PacketType::Resume.wire_id());
        let decoded = ResumeRequest::decode(&packet[crate::header::HEADER_SIZE..]).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn test_resume_request_round_trip_with_udp() {
        let token = [9u8; RESUME_TOKEN_LEN];
        let req = ResumeRequest {
            token,
            flags: crate::capabilities::HELLO_FLAG_UDP,
            udp_port: Some(5900),
            udp_session: Some(0x1234_5678),
        };
        let packet = req.packet();
        assert_eq!(packet[4], PacketType::Resume.wire_id());
        let decoded = ResumeRequest::decode(&packet[crate::header::HEADER_SIZE..]).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn test_resume_request_short_payload_fails() {
        let short = [0u8; 10];
        assert!(ResumeRequest::decode(&short).is_err());
    }
}
