//! Control commands plus NACK and receiver-feedback codecs.
//!
//! Unknown control commands are deliberately representable: [`ControlEvent`]
//! keeps the raw command byte and the host ignores the ones it does not
//! implement. [`ControlCommand::try_from`] is the strict parser.

use alloc::vec::Vec;

use crate::ProtocolError;
use crate::header::{PacketType, packet};

/// Control command: request a keyframe.
pub const CONTROL_REQUEST_KEYFRAME: u8 = 1;
/// Control command: set the bitrate ceiling in kbps.
pub const CONTROL_SET_BITRATE: u8 = 2;
/// Control command: set the capture fps.
pub const CONTROL_SET_FPS: u8 = 3;
/// Control command: request a `capabilities` packet.
pub const CONTROL_REQUEST_CAPABILITIES: u8 = 20;
/// Control command: audio off (`0`), PCM (`1`), or Opus (`2`).
pub const CONTROL_AUDIO: u8 = 21;
/// Control command: switch display by id.
pub const CONTROL_SELECT_DISPLAY: u8 = 22;
/// Control command: read the host clipboard.
pub const CONTROL_CLIPBOARD_READ: u8 = 23;
/// Control command: pause (`1`) or resume (`0`) video/audio streaming (Phase 2 D5).
pub const CONTROL_PAUSE: u8 = 24;
/// Control command: switch media video delivery to TCP fallback (Phase 2 D7).
pub const CONTROL_FALLBACK_TCP: u8 = 25;
/// Control command: mute (`1`) or unmute (`0`) host speakers while casting (Plan 18 SC4 / Phase 2 D5).
pub const CONTROL_SPEAKER_MUTE: u8 = 26;
/// Control command: activate pre-connected session (Phase 2 D8).
pub const CONTROL_ACTIVATE: u8 = 27;
/// Control command: set the session mode (Phase 3 plan 02). The value packs
/// `mode u8` in the low byte and `source u8` in the next one.
pub const CONTROL_SET_MODE: u8 = 28;
/// Control command: the viewer's display capability (Phase 3 plan 08). The
/// value packs `maxHz u16`, `vrrMinHz u8` and a `vrr` bit; see
/// [`crate::display::DisplayCapability`].
pub const CONTROL_SET_DISPLAY: u8 = 29;
/// Control command: send one still picture of the screen without starting the
/// stream. Only valid on a pre-connected session (`HELLO_FLAG_PRECONNECT`) that
/// has not been activated; the host answers with one ordinary keyframe on the
/// video path and stays paused. The value is unused (send `0`). Viewers use it
/// for the live picture on a device card.
pub const CONTROL_THUMBNAIL: u8 = 30;
/// Control command: automatic clipboard sync on (`1`) or off (`0`).
///
/// Only meaningful on a host whose capabilities carry `clipboardSync`. While it
/// is on, the host sends a clipboard packet flagged [`crate::CLIPBOARD_FLAG_SYNC`]
/// each time its own clipboard text changes, and the viewer sends its own
/// changes as ordinary clipboard packets. Each side remembers the text it last
/// exchanged, so a copy never bounces back.
///
/// A viewer that takes pictures as well adds
/// [`crate::CLIPBOARD_TAKES_PICTURES`] to the value, here and in
/// [`CONTROL_CLIPBOARD_READ`].
pub const CONTROL_CLIPBOARD_SYNC: u8 = 31;
/// Control command: this viewer can receive files from the host (`1`) or no
/// longer can (`0`).
///
/// The host then offers files with the same six packet types a viewer uses,
/// in the other direction, and with transfer ids that have
/// [`crate::files::HOST_TRANSFER_BIT`] set, so a `fileCancel` always names its
/// direction. A host never offers files to a viewer that did not send this.
pub const CONTROL_RECEIVE_FILES: u8 = 32;

/// Named control commands.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlCommand {
    RequestKeyframe = 1,
    SetBitrate = 2,
    SetFps = 3,
    RequestCapabilities = 20,
    Audio = 21,
    SelectDisplay = 22,
    ClipboardRead = 23,
    Pause = 24,
    FallbackTcp = 25,
    SpeakerMute = 26,
    Activate = 27,
    SetMode = 28,
    SetDisplay = 29,
    Thumbnail = 30,
    ClipboardSync = 31,
    ReceiveFiles = 32,
    MarkStart = 33,
    MarkPoint = 34,
    MarkClear = 35,
}

impl ControlCommand {
    /// Wire byte for this command.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown commands.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::RequestKeyframe),
            2 => Some(Self::SetBitrate),
            3 => Some(Self::SetFps),
            20 => Some(Self::RequestCapabilities),
            21 => Some(Self::Audio),
            22 => Some(Self::SelectDisplay),
            23 => Some(Self::ClipboardRead),
            24 => Some(Self::Pause),
            25 => Some(Self::FallbackTcp),
            26 => Some(Self::SpeakerMute),
            27 => Some(Self::Activate),
            28 => Some(Self::SetMode),
            29 => Some(Self::SetDisplay),
            30 => Some(Self::Thumbnail),
            31 => Some(Self::ClipboardSync),
            32 => Some(Self::ReceiveFiles),
            33 => Some(Self::MarkStart),
            34 => Some(Self::MarkPoint),
            35 => Some(Self::MarkClear),
            _ => None,
        }
    }
}

impl TryFrom<u8> for ControlCommand {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(ProtocolError::UnknownControl(value))
    }
}

impl From<ControlCommand> for u8 {
    fn from(command: ControlCommand) -> Self {
        command.wire_id()
    }
}

/// Hello-acknowledgement status values.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AckStatus {
    Ok = 0,
    /// Another client owns the host.
    Busy = 1,
    /// The requested codec could not start.
    Unsupported = 2,
    /// The request was malformed.
    BadRequest = 3,
    /// Another client owns the host, but the requester is trusted and can take over (Phase 2 D9 / SC3).
    InUse = 4,
}

impl AckStatus {
    /// Wire byte for this status.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Map a wire byte without rejecting unknown statuses.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Ok),
            1 => Some(Self::Busy),
            2 => Some(Self::Unsupported),
            3 => Some(Self::BadRequest),
            4 => Some(Self::InUse),
            _ => None,
        }
    }
}

impl TryFrom<u8> for AckStatus {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(ProtocolError::InvalidPayload {
            kind: "helloAck status",
        })
    }
}

impl From<AckStatus> for u8 {
    fn from(status: AckStatus) -> Self {
        status.wire_id()
    }
}

/// Decoded `control` payload.
///
/// `command` stays a raw byte so a host can ignore a command from a newer
/// client. Use [`ControlEvent::control_command`] for the strict enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlEvent {
    pub command: u8,
    pub value: u32,
}

impl ControlEvent {
    /// Parse a control payload; a missing value is `0`.
    ///
    /// # Errors
    ///
    /// `payload_too_short` when the command byte itself is missing.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let command = *payload.first().ok_or(ProtocolError::PayloadTooShort {
            kind: "control",
            needed: 1,
            actual: 0,
        })?;
        Ok(Self {
            command,
            value: read_u32(payload, 1).unwrap_or(0),
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Strict mapping from the command byte.
    ///
    /// # Errors
    ///
    /// `unknown_control` for a command this crate does not name.
    pub fn control_command(self) -> Result<ControlCommand, ProtocolError> {
        ControlCommand::try_from(self.command)
    }

    /// Encode the five-byte form with an explicit value.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        control_packet(self.command, self.value)
    }

    /// Encode a complete `control` frame.
    #[must_use]
    pub fn packet(&self) -> Vec<u8> {
        packet(PacketType::Control.wire_id(), 0, &self.encode())
    }
}

/// Encode a control payload with a value. The Tauri client always uses this
/// five-byte shape.
#[must_use]
pub fn control_packet(command: u8, value: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(5);
    payload.push(command);
    payload.extend_from_slice(&value.to_be_bytes());
    payload
}

/// Decoded `nack` payload: frame id, FEC group, and data-shard indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NackEvent {
    pub frame_id: u32,
    pub group_id: u16,
    pub indices: Vec<u8>,
}

impl NackEvent {
    /// Parse a NACK payload.
    ///
    /// The payload must be exactly `7 + count` bytes and `count` must be
    /// non-zero; trailing bytes are rejected so the next frame boundary stays
    /// unambiguous.
    ///
    /// # Errors
    ///
    /// `payload_too_short` or `invalid_payload`.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 7 {
            return Err(ProtocolError::PayloadTooShort {
                kind: "nack",
                needed: 7,
                actual: payload.len(),
            });
        }
        let frame_id = read_u32(payload, 0).ok_or(ProtocolError::PayloadTooShort {
            kind: "nack",
            needed: 4,
            actual: payload.len(),
        })?;
        let group_id = read_u16(payload, 4).ok_or(ProtocolError::PayloadTooShort {
            kind: "nack",
            needed: 6,
            actual: payload.len(),
        })?;
        let count = usize::from(payload[6]);
        if count == 0 || payload.len() != 7 + count {
            return Err(ProtocolError::InvalidPayload { kind: "nack" });
        }
        Ok(Self {
            frame_id,
            group_id,
            indices: payload[7..].to_vec(),
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Encode the NACK payload.
    ///
    /// # Errors
    ///
    /// `invalid_payload` when there are zero or more than 255 indices.
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        nack_payload(self.frame_id, self.group_id, &self.indices)
    }
}

/// Encode a NACK payload.
///
/// # Errors
///
/// `invalid_payload` when there are zero or more than 255 indices.
pub fn nack_payload(
    frame_id: u32,
    group_id: u16,
    indices: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    let count = u8::try_from(indices.len())
        .ok()
        .filter(|count| *count != 0)
        .ok_or(ProtocolError::InvalidPayload { kind: "nack" })?;
    let mut payload = Vec::with_capacity(7 + indices.len());
    payload.extend_from_slice(&frame_id.to_be_bytes());
    payload.extend_from_slice(&group_id.to_be_bytes());
    payload.push(count);
    payload.extend_from_slice(indices);
    Ok(payload)
}

/// Encode a complete `nack` frame.
///
/// # Errors
///
/// `invalid_payload` when there are zero or more than 255 indices.
pub fn nack_packet(frame_id: u32, group_id: u16, indices: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    let payload = nack_payload(frame_id, group_id, indices)?;
    Ok(packet(PacketType::Nack.wire_id(), 0, &payload))
}

/// Decoded `feedback` receiver report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeedbackEvent {
    pub received_packets: u32,
    pub lost_packets: u32,
    pub nack_requests: u32,
    pub fec_recovered_packets: u32,
    pub rtt_ms: u32,
    pub arrival_gap_p95_ms: u32,
    pub decode_queue: u16,
    pub playout_queue: u16,
    pub delay_gradient_us: i32,
}

impl FeedbackEvent {
    /// Parse a receiver report; longer payloads are accepted and the tail is
    /// ignored so a future extension can append fields.
    ///
    /// # Errors
    ///
    /// `payload_too_short` below 28 bytes.
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        if payload.len() < 28 {
            return Err(ProtocolError::PayloadTooShort {
                kind: "feedback",
                needed: 28,
                actual: payload.len(),
            });
        }
        let delay_gradient_us = if payload.len() >= 32 {
            read_i32(payload, 28).ok_or(no_room(payload))?
        } else {
            0
        };
        Ok(Self {
            received_packets: read_u32(payload, 0).ok_or(no_room(payload))?,
            lost_packets: read_u32(payload, 4).ok_or(no_room(payload))?,
            nack_requests: read_u32(payload, 8).ok_or(no_room(payload))?,
            fec_recovered_packets: read_u32(payload, 12).ok_or(no_room(payload))?,
            rtt_ms: read_u32(payload, 16).ok_or(no_room(payload))?,
            arrival_gap_p95_ms: read_u32(payload, 20).ok_or(no_room(payload))?,
            decode_queue: read_u16(payload, 24).ok_or(no_room(payload))?,
            playout_queue: read_u16(payload, 26).ok_or(no_room(payload))?,
            delay_gradient_us,
        })
    }

    /// Historical `Option` parser.
    #[must_use]
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Self::decode(payload).ok()
    }

    /// Encode the receiver report (28 bytes legacy, 32 bytes with delay gradient).
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(if self.delay_gradient_us != 0 { 32 } else { 28 });
        payload.extend_from_slice(&self.received_packets.to_be_bytes());
        payload.extend_from_slice(&self.lost_packets.to_be_bytes());
        payload.extend_from_slice(&self.nack_requests.to_be_bytes());
        payload.extend_from_slice(&self.fec_recovered_packets.to_be_bytes());
        payload.extend_from_slice(&self.rtt_ms.to_be_bytes());
        payload.extend_from_slice(&self.arrival_gap_p95_ms.to_be_bytes());
        payload.extend_from_slice(&self.decode_queue.to_be_bytes());
        payload.extend_from_slice(&self.playout_queue.to_be_bytes());
        if self.delay_gradient_us != 0 {
            payload.extend_from_slice(&self.delay_gradient_us.to_be_bytes());
        }
        payload
    }
}

/// Encode a complete `feedback` frame.
#[must_use]
pub fn feedback_packet(event: &FeedbackEvent) -> Vec<u8> {
    packet(PacketType::Feedback.wire_id(), 0, &event.encode())
}

fn no_room(payload: &[u8]) -> ProtocolError {
    ProtocolError::PayloadTooShort {
        kind: "feedback",
        needed: 28,
        actual: payload.len(),
    }
}

use crate::wire::{read_i32, read_u16, read_u32};

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::header::HEADER_SIZE;

    #[test]
    fn control_commands_and_statuses_are_stable() {
        for id in [1, 2, 3, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32] {
            let command = ControlCommand::try_from(id).expect("known");
            assert_eq!(command.wire_id(), id);
            assert_eq!(u8::from(command), id);
        }
        assert_eq!(
            ControlCommand::try_from(99),
            Err(ProtocolError::UnknownControl(99))
        );
        assert_eq!(AckStatus::try_from(1), Ok(AckStatus::Busy));
        assert_eq!(AckStatus::Busy.wire_id(), 1);
    }

    #[test]
    fn control_keeps_unknown_commands_and_a_missing_value() {
        let event = ControlEvent::decode(&[0x63, 0, 0, 0, 0x2a]).expect("control");
        assert_eq!(event.command, 99);
        assert_eq!(event.value, 42);
        assert_eq!(
            event.control_command(),
            Err(ProtocolError::UnknownControl(99))
        );

        let no_value = ControlEvent::decode(&[CONTROL_REQUEST_KEYFRAME]).expect("control");
        assert_eq!(no_value.value, 0);
        assert_eq!(no_value.encode(), [CONTROL_REQUEST_KEYFRAME, 0, 0, 0, 0]);
    }

    #[test]
    fn nack_roundtrips_and_rejects_trailing_bytes() {
        let payload = crate::vectors::decode_hex("00000007000203000205").expect("hex");
        let event = NackEvent::decode(&payload).expect("nack");
        assert_eq!(event.frame_id, 7);
        assert_eq!(event.group_id, 2);
        assert_eq!(event.indices, [0, 2, 5]);
        assert_eq!(event.encode().expect("encode"), payload);

        let trailing = crate::vectors::decode_hex("00000007000203000205aa").expect("hex");
        assert_eq!(
            NackEvent::decode(&trailing),
            Err(ProtocolError::InvalidPayload { kind: "nack" })
        );
        assert!(NackEvent::parse(&trailing).is_none());
        assert_eq!(
            nack_payload(1, 2, &[]),
            Err(ProtocolError::InvalidPayload { kind: "nack" })
        );
    }

    #[test]
    fn feedback_roundtrips_the_vector() {
        let payload =
            crate::vectors::decode_hex("00000001000000020000000300000004000000050000000600070008")
                .expect("hex");
        let event = FeedbackEvent::decode(&payload).expect("feedback");
        assert_eq!(event.received_packets, 1);
        assert_eq!(event.lost_packets, 2);
        assert_eq!(event.nack_requests, 3);
        assert_eq!(event.fec_recovered_packets, 4);
        assert_eq!(event.rtt_ms, 5);
        assert_eq!(event.arrival_gap_p95_ms, 6);
        assert_eq!(event.decode_queue, 7);
        assert_eq!(event.playout_queue, 8);
        assert_eq!(event.delay_gradient_us, 0);
        assert_eq!(event.encode(), payload);
        let frame = feedback_packet(&event);
        assert_eq!(frame[4], PacketType::Feedback.wire_id());
        assert_eq!(&frame[HEADER_SIZE..], payload.as_slice());
    }

    #[test]
    fn feedback_with_delay_gradient_roundtrips() {
        let event = FeedbackEvent {
            received_packets: 100,
            lost_packets: 1,
            nack_requests: 1,
            fec_recovered_packets: 0,
            rtt_ms: 12,
            arrival_gap_p95_ms: 15,
            decode_queue: 2,
            playout_queue: 1,
            delay_gradient_us: 14_500,
        };
        let encoded = event.encode();
        assert_eq!(encoded.len(), 32);
        let decoded = FeedbackEvent::decode(&encoded).expect("decoded");
        assert_eq!(decoded, event);
    }
}
