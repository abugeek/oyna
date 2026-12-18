//! `hello` and `helloAck` codecs.
//!
//! `hello` is the first packet a client sends; `helloAck` answers it with the
//! negotiated size, codec, display geometry, and transport. Both have grown
//! optional trailing fields without changing the version byte, so the decoders
//! accept every historical length.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::capabilities::{
    HELLO_FLAG_CONTROLLER_ONLY, HELLO_FLAG_DELAY_GRADIENT, HELLO_FLAG_MATCH_REFRESH,
    HELLO_FLAG_PRECONNECT, HELLO_FLAG_ROLE_REVERSE, HELLO_FLAG_TAKEOVER, HELLO_FLAG_UDP,
    HELLO_SESSION_KEYS, SESSION_KEYS, UPLINK_DELAY_GRADIENT,
};
use crate::header::{PacketType, packet};

/// Byte offset of the uplink capability flags in `helloAck`.
///
/// Older acknowledgements are 24 bytes long and every client parser accepts
/// trailing bytes, so the flag is invisible to clients that predate it.
pub const HELLO_ACK_UPLINK_OFFSET: usize = 24;
/// Length of the per-session nonce appended to a `helloAck`.
pub const SESSION_NONCE_LEN: usize = 16;

/// Hello acknowledgement status for "another client owns the host".
pub const ACK_STATUS_BUSY: u8 = 1;
/// Hello acknowledgement status for "the requested codec could not start".
pub const ACK_STATUS_UNSUPPORTED: u8 = 2;
/// Hello acknowledgement status for "the request was malformed".
pub const ACK_STATUS_BAD_REQUEST: u8 = 3;
/// Hello acknowledgement status for "another trusted client owns the host; may take over" (Phase 2 D9 / SC3).
pub const ACK_STATUS_IN_USE: u8 = 4;

/// Client hello request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub codec: u8,
    pub flags: u8,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub bitrate_kbps: u32,
    pub quality: u8,
    /// Codecs the client can hardware-decode (`oyna_transport::codec` mask).
    /// `None` for a client that predates AV1 negotiation.
    pub codec_mask: Option<u8>,
    pub udp_port: Option<u16>,
    pub udp_session: Option<u32>,
}

impl Hello {
    /// Oldest hello on the wire: version through bitrate.
    pub const MIN_PAYLOAD_LEN: usize = 14;

    /// Parse a hello payload, preserving the historical `Option` API.
    ///
    /// Prefer [`Hello::decode`] when the caller wants to log the reason.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Parse a hello payload.
    ///
    /// # Errors
    ///
    /// `payload_too_short` when fewer than 14 bytes are present, or when the
    /// UDP flag is set without the trailing port and session id.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < Self::MIN_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooShort {
                kind: "hello",
                needed: Self::MIN_PAYLOAD_LEN,
                actual: payload.len(),
            });
        }
        let version = read_u16(payload, 0).ok_or(no_room("hello", 2, payload))?;
        let codec = payload[2];
        let flags = payload[3];
        let width = read_u16(payload, 4).ok_or(no_room("hello", 6, payload))?;
        let height = read_u16(payload, 6).ok_or(no_room("hello", 8, payload))?;
        let fps = read_u16(payload, 8).ok_or(no_room("hello", 10, payload))?;
        let bitrate_kbps = read_u32(payload, 10).ok_or(no_room("hello", 14, payload))?;
        let quality = payload.get(14).copied().unwrap_or(0);
        let udp = flags & HELLO_FLAG_UDP != 0;
        let (udp_port, udp_session) = if udp {
            let port = read_u16(payload, 15).ok_or(ProtocolError::PayloadTooShort {
                kind: "hello",
                needed: 17,
                actual: payload.len(),
            })?;
            let session = read_u32(payload, 17).ok_or(ProtocolError::PayloadTooShort {
                kind: "hello",
                needed: 21,
                actual: payload.len(),
            })?;
            (Some(port), Some(session))
        } else {
            (None, None)
        };
        let codec_mask = codec_mask_from_hello(payload, udp);
        Ok(Self {
            version,
            codec,
            flags,
            width,
            height,
            fps,
            bitrate_kbps,
            quality,
            codec_mask,
            udp_port,
            udp_session,
        })
    }

    /// Encode the hello payload.
    ///
    /// The UDP flag bit is set whenever a `udp_port` is present, matching the
    /// Tauri client's historic encoder. The `quality` byte is always written
    /// (zero means "host default") and the optional codec mask comes last.
    #[must_use]
    pub fn encode_payload(&self) -> Vec<u8> {
        let udp = self.udp_port.is_some();
        let flags = if udp {
            self.flags | HELLO_FLAG_UDP
        } else {
            self.flags
        };
        let mut payload = Vec::with_capacity(if udp { 22 } else { 16 });
        payload.extend_from_slice(&self.version.to_be_bytes());
        payload.push(self.codec);
        payload.push(flags);
        payload.extend_from_slice(&self.width.to_be_bytes());
        payload.extend_from_slice(&self.height.to_be_bytes());
        payload.extend_from_slice(&self.fps.to_be_bytes());
        payload.extend_from_slice(&self.bitrate_kbps.to_be_bytes());
        payload.push(self.quality);
        if let Some(port) = self.udp_port {
            payload.extend_from_slice(&port.to_be_bytes());
            payload.extend_from_slice(&self.udp_session.unwrap_or(0).to_be_bytes());
        }
        if let Some(mask) = self.codec_mask {
            payload.push(mask);
        }
        payload
    }

    /// Encode a complete `hello` frame.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::Hello.wire_id(), 0, &self.encode_payload())
    }

    /// Encode a complete `hello` frame that also carries the asking device's
    /// name, for a one-off visitor the host has no record of.
    ///
    /// The name goes after the codec mask as one length byte and up to
    /// [`MAX_HELLO_NAME_LEN`] bytes of UTF-8. Older hosts ignore the trailing
    /// bytes. Without a codec mask there is no fixed place for it, so the
    /// name is left out; an empty or unusable name is left out too.
    #[must_use]
    pub fn packet_with_name(&self, name: Option<&str>) -> Vec<u8> {
        let mut payload = self.encode_payload();
        if self.codec_mask.is_some()
            && let Some(name) = name.and_then(clean_hello_name)
        {
            // `clean_hello_name` caps the length, so it always fits a byte.
            let length = u8::try_from(name.len()).unwrap_or(0);
            if length > 0 {
                payload.push(length);
                payload.extend_from_slice(name.as_bytes());
            }
        }
        packet(PacketType::Hello.wire_id(), 0, &payload)
    }

    /// The client asked for per-session media keys.
    #[must_use]
    pub fn wants_session_keys(self) -> bool {
        self.flags & HELLO_SESSION_KEYS != 0
    }

    /// Whether the dial-and-serve role flip flag is set (Phase 2 D1).
    #[must_use]
    pub fn is_role_reverse(self) -> bool {
        self.flags & HELLO_FLAG_ROLE_REVERSE != 0
    }

    /// Whether the takeover request flag is set (Phase 2 D9 / SC3).
    #[must_use]
    pub fn is_takeover(self) -> bool {
        self.flags & HELLO_FLAG_TAKEOVER != 0
    }

    /// Whether the client supports delay-gradient congestion control (Phase 2 D7).
    #[must_use]
    pub fn wants_delay_gradient(self) -> bool {
        self.flags & HELLO_FLAG_DELAY_GRADIENT != 0
    }

    /// The client asked the host to match the display refresh rate to `fps`
    /// (hello flag bit 0).
    #[must_use]
    pub fn wants_match_refresh(self) -> bool {
        self.flags & HELLO_FLAG_MATCH_REFRESH != 0
    }

    /// Whether the client wants to pre-connect on hover and warm encoder (Phase 2 D8).
    #[must_use]
    pub fn wants_preconnect(self) -> bool {
        self.flags & HELLO_FLAG_PRECONNECT != 0
    }

    /// Whether the viewer asks to join as a controller-only guest (Phase 3
    /// plan 03, P3): its pads are injected, everything else is refused.
    #[must_use]
    pub fn is_controller_only(self) -> bool {
        self.flags & HELLO_FLAG_CONTROLLER_ONLY != 0
    }

    /// The hello carries a usable OYN2 UDP endpoint.
    #[must_use]
    pub fn use_udp(self) -> bool {
        self.udp_port.is_some_and(|port| port != 0)
            && self.udp_session.is_some_and(|session| session != 0)
    }
}

/// Host hello acknowledgement.
#[derive(Debug, Clone, PartialEq)]
pub struct HelloAck {
    pub status: u8,
    pub codec: u8,
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub display_id: u32,
    pub point_width: f32,
    pub point_height: f32,
    /// `0` = OYN1 TCP video, `1` = OYN2 UDP video.
    pub transport: u8,
    /// `0` = pointer coordinates in video pixels, `1` = desktop points.
    pub input_space: u8,
    pub udp_source_port: u16,
    pub uplink_flags: u8,
    /// Present exactly when [`AckUplinkFlags::SESSION_KEYS`] is set.
    pub session_nonce: Option<[u8; SESSION_NONCE_LEN]>,
    /// Device name of the active session holder when status is `ACK_STATUS_IN_USE` (Phase 2 D9 / SC3).
    pub holder_name: Option<alloc::string::String>,
}

impl HelloAck {
    /// Minimum successful acknowledgement: status through input space.
    pub const MIN_PAYLOAD_LEN: usize = 21;

    /// Parse a hello acknowledgement payload.
    ///
    /// Accepts the legacy 21- and 24-byte shapes and the 25-byte uplink shape.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 21 bytes, or `invalid_payload` when the
    /// session-key flag is set without the 16-byte nonce.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < Self::MIN_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooShort {
                kind: "helloAck",
                needed: Self::MIN_PAYLOAD_LEN,
                actual: payload.len(),
            });
        }
        let width = read_u16(payload, 2).ok_or(no_room("helloAck", 4, payload))?;
        let height = read_u16(payload, 4).ok_or(no_room("helloAck", 6, payload))?;
        let fps = read_u16(payload, 6).ok_or(no_room("helloAck", 8, payload))?;
        let display_id = read_u32(payload, 8).ok_or(no_room("helloAck", 12, payload))?;
        let point_width = read_f32(payload, 12).ok_or(no_room("helloAck", 16, payload))?;
        let point_height = read_f32(payload, 16).ok_or(no_room("helloAck", 20, payload))?;
        let transport = payload[20];
        let input_space = payload.get(21).copied().unwrap_or(0);
        let udp_source_port = read_u16(payload, 22).unwrap_or(0);
        let uplink_flags = payload.get(HELLO_ACK_UPLINK_OFFSET).copied().unwrap_or(0);
        let session_nonce = if SESSION_KEYS & uplink_flags != 0 {
            let start = HELLO_ACK_UPLINK_OFFSET + 1;
            let bytes = payload
                .get(start..start + SESSION_NONCE_LEN)
                .ok_or(ProtocolError::InvalidPayload { kind: "helloAck" })?;
            let mut nonce = [0u8; SESSION_NONCE_LEN];
            nonce.copy_from_slice(bytes);
            Some(nonce)
        } else {
            None
        };
        let trailing_start = if SESSION_KEYS & uplink_flags != 0 {
            HELLO_ACK_UPLINK_OFFSET + 1 + SESSION_NONCE_LEN
        } else if payload.len() > HELLO_ACK_UPLINK_OFFSET {
            HELLO_ACK_UPLINK_OFFSET + 1
        } else {
            payload.len()
        };
        let holder_name = if payload.len() > trailing_start {
            core::str::from_utf8(&payload[trailing_start..])
                .ok()
                .map(alloc::string::ToString::to_string)
        } else {
            None
        };
        Ok(Self {
            status: payload[0],
            codec: payload[1],
            width,
            height,
            fps,
            display_id,
            point_width,
            point_height,
            transport,
            input_space,
            udp_source_port,
            uplink_flags,
            session_nonce,
            holder_name,
        })
    }

    /// Whether the host agreed to delay-gradient congestion control (Phase 2 D7).
    #[must_use]
    pub fn uses_delay_gradient(&self) -> bool {
        self.uplink_flags & UPLINK_DELAY_GRADIENT != 0
    }

    /// Encode the acknowledgement payload.
    ///
    /// The nonce is appended after the uplink flags byte when present.
    #[must_use]
    pub fn encode_payload(&self) -> Vec<u8> {
        let mut payload =
            Vec::with_capacity(25 + self.session_nonce.map_or(0, |_| SESSION_NONCE_LEN));
        payload.push(self.status);
        payload.push(self.codec);
        payload.extend_from_slice(&self.width.to_be_bytes());
        payload.extend_from_slice(&self.height.to_be_bytes());
        payload.extend_from_slice(&self.fps.to_be_bytes());
        payload.extend_from_slice(&self.display_id.to_be_bytes());
        payload.extend_from_slice(&self.point_width.to_be_bytes());
        payload.extend_from_slice(&self.point_height.to_be_bytes());
        payload.push(self.transport);
        payload.push(self.input_space);
        payload.extend_from_slice(&self.udp_source_port.to_be_bytes());
        payload.push(self.uplink_flags);
        if let Some(nonce) = self.session_nonce {
            payload.extend_from_slice(&nonce);
        }
        if let Some(holder) = &self.holder_name {
            payload.extend_from_slice(holder.as_bytes());
        }
        payload
    }

    /// Encode a complete `helloAck` frame.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::HelloAck.wire_id(), 0, &self.encode_payload())
    }
}

/// Encode an `IN_USE` acknowledgement with the current holder's device name (Phase 2 D9 / SC3).
#[must_use]
pub fn hello_ack_in_use(holder_name: &str) -> Vec<u8> {
    HelloAck {
        status: ACK_STATUS_IN_USE,
        codec: 0,
        width: 0,
        height: 0,
        fps: 0,
        display_id: 0,
        point_width: 0.0,
        point_height: 0.0,
        transport: 0,
        input_space: 1,
        udp_source_port: 0,
        uplink_flags: 0,
        session_nonce: None,
        holder_name: Some(alloc::string::ToString::to_string(holder_name)),
    }
    .packet()
}

/// Encode a successful hello acknowledgement with the Windows input space.
///
/// Pass `status` as [`ACK_STATUS_BUSY`] or one of the other status bytes.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn hello_ack(
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
) -> Vec<u8> {
    hello_ack_with_nonce(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        None,
    )
}

/// Like [`hello_ack`], with the host's per-session nonce appended after the
/// uplink flags byte (payload 41 bytes) when the session uses per-session keys.
#[allow(clippy::too_many_arguments)]
#[must_use]
pub fn hello_ack_with_nonce(
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
    session_nonce: Option<&[u8; SESSION_NONCE_LEN]>,
) -> Vec<u8> {
    HelloAck {
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        // Windows accepts absolute pointer events in desktop point space.
        input_space: 1,
        udp_source_port,
        uplink_flags,
        session_nonce: session_nonce.copied(),
        holder_name: None,
    }
    .packet()
}

/// The capability mask in a hello payload, if present.
///
/// It is the final byte: offset 15 without the OYN2 fields, 21 with them.
#[must_use]
pub fn codec_mask_from_hello(payload: &[u8], udp: bool) -> Option<u8> {
    payload.get(if udp { 21 } else { 15 }).copied()
}

/// Longest device name a `hello` may carry, in bytes. The same bound as a
/// pairing name, so a name that pairs also fits here.
pub const MAX_HELLO_NAME_LEN: usize = 64;

/// The name a one-off visitor put in its `hello`, if any.
///
/// It is the visitor's own claim: nothing checks it, so a prompt shows it as
/// what the device calls itself, never as a device the host knows. Returns
/// `None` when there is no name, the length byte is out of bounds, the bytes
/// are not UTF-8, or nothing printable is left after cleaning.
#[must_use]
pub fn hello_device_name(payload: &[u8]) -> Option<alloc::string::String> {
    let flags = *payload.get(3)?;
    let udp = flags & HELLO_FLAG_UDP != 0;
    let mask_offset = if udp { 21 } else { 15 };
    // The name needs the codec mask in front of it.
    payload.get(mask_offset)?;
    let length_offset = mask_offset + 1;
    let length = usize::from(*payload.get(length_offset)?);
    if length == 0 || length > MAX_HELLO_NAME_LEN {
        return None;
    }
    let bytes = payload.get(length_offset + 1..length_offset + 1 + length)?;
    clean_hello_name(core::str::from_utf8(bytes).ok()?)
}

/// Trims a device name and drops characters that could disguise it in a
/// prompt: control characters and the invisible marks that reorder or hide
/// text (bidirectional overrides, zero-width characters). Cut at
/// [`MAX_HELLO_NAME_LEN`] bytes on a character boundary.
fn clean_hello_name(name: &str) -> Option<alloc::string::String> {
    let mut cleaned = alloc::string::String::new();
    for character in name.chars() {
        if character.is_control() || is_invisible_mark(character) {
            continue;
        }
        if cleaned.len() + character.len_utf8() > MAX_HELLO_NAME_LEN {
            break;
        }
        cleaned.push(character);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(alloc::string::ToString::to_string(trimmed))
    }
}

/// Unicode format characters that change how a name reads without showing.
const fn is_invisible_mark(character: char) -> bool {
    matches!(
        character,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn no_room(kind: &'static str, needed: usize, payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind,
        needed,
        actual: payload.len(),
    }
}

use crate::wire::{read_u16, read_u32};

fn read_f32(bytes: &[u8], offset: usize) -> Option<f32> {
    read_u32(bytes, offset).map(f32::from_bits)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::{HEADER_SIZE, decode_frame_exact};

    #[test]
    fn hello_roundtrips_the_full_vector_payload() {
        let payload = decode_hex_payload("000103020a0005a00078000138804ba4101234567805");
        let hello = Hello::decode(&payload).expect("hello");
        assert_eq!(hello.version, 1);
        assert_eq!(hello.codec, 3);
        assert_eq!(hello.flags, 0x02);
        assert_eq!(hello.width, 2560);
        assert_eq!(hello.height, 1440);
        assert_eq!(hello.fps, 120);
        assert_eq!(hello.bitrate_kbps, 80_000);
        assert_eq!(hello.quality, 75);
        assert_eq!(hello.codec_mask, Some(0x05));
        assert_eq!(hello.udp_port, Some(0xa410));
        assert_eq!(hello.udp_session, Some(0x1234_5678));
        assert!(hello.use_udp());
        assert_eq!(hello.encode_payload(), payload);
    }

    #[test]
    fn legacy_hello_without_quality_still_parses() {
        let payload = decode_hex_payload("000103000a0005a0007800013880");
        let hello = Hello::decode(&payload).expect("hello");
        assert_eq!(hello.quality, 0);
        assert_eq!(hello.codec_mask, None);
        assert_eq!(hello.udp_port, None);
        assert!(!hello.use_udp());
        assert_eq!(hello.width, 2560);
        assert_eq!(hello.height, 1440);
    }

    #[test]
    fn hello_flag_bit_zero_requests_refresh_matching() {
        let mut hello = Hello::decode(&[
            0, 1, 1, 0b001, 5, 0, 2, 208, 0, 60, 0, 0, 78, 32, 80, 0, 0, 0, 0, 0, 0, 7, 1,
        ])
        .expect("hello");
        assert!(hello.wants_match_refresh());
        hello.flags = 0b110;
        assert!(!hello.wants_match_refresh());
    }

    #[test]
    fn hello_flag_bit_two_requests_session_keys() {
        let mut hello = Hello::decode(&[
            0, 1, 1, 0b110, 5, 0, 2, 208, 0, 60, 0, 0, 78, 32, 80, 0, 0, 0, 0, 0, 0, 7, 1,
        ])
        .expect("hello");
        assert!(hello.wants_session_keys());
        hello.flags = 0b010;
        assert!(!hello.wants_session_keys());
    }

    #[test]
    fn udp_flag_without_the_fields_is_rejected() {
        let payload = decode_hex_payload("000103020a0005a0007800013880");
        assert_eq!(
            Hello::decode(&payload),
            Err(ProtocolError::PayloadTooShort {
                kind: "hello",
                needed: 17,
                actual: 14
            })
        );
        assert!(Hello::parse(&payload).is_none());
    }

    #[test]
    fn hello_ack_roundtrips_the_25_byte_shape() {
        let frame = hello_ack(
            0,
            2,
            1920,
            1080,
            60,
            0x0102_0304,
            1920.0,
            1080.0,
            1,
            42_000,
            1,
        );
        let payload = &frame[HEADER_SIZE..];
        let ack = HelloAck::decode(payload).expect("ack");
        assert_eq!(ack.status, 0);
        assert_eq!(ack.codec, 2);
        assert_eq!(ack.width, 1920);
        assert_eq!(ack.height, 1080);
        assert_eq!(ack.fps, 60);
        assert_eq!(ack.display_id, 0x0102_0304);
        assert!((ack.point_width - 1920.0).abs() <= f32::EPSILON);
        assert!((ack.point_height - 1080.0).abs() <= f32::EPSILON);
        assert_eq!(ack.transport, 1);
        assert_eq!(ack.input_space, 1);
        assert_eq!(ack.udp_source_port, 42_000);
        assert_eq!(ack.uplink_flags, 1);
        assert_eq!(ack.session_nonce, None);
        assert_eq!(ack.encode_payload(), payload);
    }

    #[test]
    fn hello_ack_carries_the_session_nonce_after_the_flags() {
        let nonce = [7u8; SESSION_NONCE_LEN];
        let packet = hello_ack_with_nonce(
            0,
            1,
            1280,
            720,
            60,
            0,
            1280.0,
            720.0,
            1,
            40_000,
            3,
            Some(&nonce),
        );
        let payload = &packet[HEADER_SIZE..];
        assert_eq!(payload.len(), 41);
        assert_eq!(payload[24], 3, "uplink NACK and session keys");
        assert_eq!(&payload[25..], &nonce);
        let frame = decode_frame_exact(&packet).expect("frame");
        let ack = HelloAck::decode(frame.payload).expect("ack");
        assert_eq!(ack.session_nonce, Some(nonce));
        assert_eq!(ack.packet(), packet);
        let plain = hello_ack(0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 1, 40_000, 1);
        assert_eq!(plain[HEADER_SIZE..].len(), 25, "no nonce unless asked");
    }

    #[test]
    fn hello_ack_rejects_the_session_key_flag_without_a_nonce() {
        // The corpus keeps a 25-byte ack that sets both uplink bits but has no
        // nonce. A real client must not guess a key, so decoding it fails.
        let payload = decode_hex_payload("000207800438003c0102030444f00000448700000101a41003");
        assert_eq!(payload.len(), 25);
        assert_eq!(
            HelloAck::decode(&payload),
            Err(ProtocolError::InvalidPayload { kind: "helloAck" })
        );
    }

    #[test]
    fn hello_ack_accepts_legacy_21_and_24_byte_shapes() {
        let legacy = decode_hex_payload("000207800438003c0102030444f000004487000001");
        let ack = HelloAck::decode(&legacy).expect("21-byte ack");
        assert_eq!(ack.udp_source_port, 0);
        assert_eq!(ack.uplink_flags, 0);
        assert_eq!(ack.input_space, 0, "a legacy 21-byte ack has no byte 21");

        let short = decode_hex_payload("000207800438003c01");
        assert_eq!(
            HelloAck::decode(&short),
            Err(ProtocolError::PayloadTooShort {
                kind: "helloAck",
                needed: 21,
                actual: 9
            })
        );
    }

    fn named_hello(udp: bool, mask: Option<u8>) -> Hello {
        Hello {
            version: 1,
            codec: 1,
            flags: if udp { HELLO_FLAG_UDP } else { 0 },
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8_000,
            quality: 0,
            codec_mask: mask,
            udp_port: udp.then_some(5_000),
            udp_session: udp.then_some(7),
        }
    }

    fn payload_of(frame: &[u8]) -> &[u8] {
        &frame[HEADER_SIZE..]
    }

    #[test]
    fn a_hello_carries_the_visitors_name_with_and_without_udp() {
        for udp in [false, true] {
            let hello = named_hello(udp, Some(0b11));
            let frame = hello.packet_with_name(Some("Abu's iPhone"));
            let payload = payload_of(&frame);
            assert_eq!(hello_device_name(payload).as_deref(), Some("Abu's iPhone"));
            // The rest of the hello reads exactly as before.
            assert_eq!(Hello::decode(payload).unwrap(), hello);
        }
    }

    #[test]
    fn a_hello_without_a_name_or_codec_mask_has_none() {
        let plain = named_hello(false, Some(1)).packet();
        assert_eq!(hello_device_name(payload_of(&plain)), None);
        let no_mask = named_hello(false, None).packet_with_name(Some("Phone"));
        assert_eq!(no_mask, named_hello(false, None).packet());
        assert_eq!(hello_device_name(payload_of(&no_mask)), None);
        let blank = named_hello(false, Some(1)).packet_with_name(Some("  \u{202E} "));
        assert_eq!(blank, named_hello(false, Some(1)).packet());
    }

    #[test]
    fn a_hello_name_is_cleaned_and_bounded() {
        let frame =
            named_hello(false, Some(1)).packet_with_name(Some("  Ev\u{202E}il\u{200B}\nPad  "));
        assert_eq!(
            hello_device_name(payload_of(&frame)).as_deref(),
            Some("EvilPad")
        );
        let long = "\u{e9}".repeat(40); // 80 bytes
        let frame = named_hello(false, Some(1)).packet_with_name(Some(&long));
        let name = hello_device_name(payload_of(&frame)).unwrap();
        assert_eq!(name.len(), 64);
        assert!(name.chars().all(|c| c == '\u{e9}'));
    }

    #[test]
    fn a_hostile_name_length_is_refused() {
        let mut payload = named_hello(false, Some(1)).encode_payload();
        payload.push(200);
        payload.extend_from_slice(&[b'a'; 10]);
        assert_eq!(hello_device_name(&payload), None, "length over the cap");
        let mut payload = named_hello(false, Some(1)).encode_payload();
        payload.push(20);
        payload.extend_from_slice(b"short");
        assert_eq!(hello_device_name(&payload), None, "length past the end");
        let mut payload = named_hello(false, Some(1)).encode_payload();
        payload.push(2);
        payload.extend_from_slice(&[0xff, 0xfe]);
        assert_eq!(hello_device_name(&payload), None, "not UTF-8");
        assert_eq!(hello_device_name(&[]), None);
    }

    fn decode_hex_payload(hex: &str) -> Vec<u8> {
        crate::vectors::decode_hex(hex).expect("valid hex")
    }
}
