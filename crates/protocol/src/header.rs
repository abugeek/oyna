//! OYN1 TCP framing: the 16-byte header and one frame at a time.
//!
//! This module is deliberately I/O-free. Hosts and viewers keep their async
//! socket loops and call [`decode_header`] before allocating, then
//! [`decode_frame`] for a borrowed frame. The byte-exact specification is
//! `docs/design/oyn1-wire.md`.
//!
//! Unknown packet types are forwarded by the framing layer: [`PacketHeader`]
//! keeps the raw wire byte and [`PacketType::try_from`] is the only strict
//! parser. That rule is what lets an old host ignore a future packet without
//! closing the connection.

use alloc::vec::Vec;

use crate::ProtocolError;

/// ASCII magic at the start of every OYN1 frame.
pub const MAGIC: [u8; 4] = *b"OYN1";
/// Fixed header size before the payload.
pub const HEADER_SIZE: usize = 16;
/// Largest payload a frame may declare: 16 MiB, checked before allocation.
pub const MAX_OYN1_PAYLOAD: usize = 16 * 1024 * 1024;

/// OYN1 packet type, with the wire value as the discriminant.
///
/// Keep this in sync with `docs/design/oyn1-wire.md` section 2.2. Types 17-19
/// already exist in the Windows host and the Tauri viewer; they are not
/// extensions invented by this crate. Types 20-25 are the Phase 1 file
/// transfer (plan 06 section C) and only exist after a host advertises the
/// `files` capability.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PacketType {
    Hello = 1,
    HelloAck = 2,
    Video = 3,
    Mouse = 4,
    Key = 5,
    Control = 6,
    Ping = 7,
    Pong = 8,
    Nack = 9,
    Feedback = 10,
    Timing = 11,
    Capabilities = 12,
    Audio = 13,
    Clipboard = 14,
    Notice = 15,
    Gamepad = 16,
    /// One signed trust record (introduction or revocation) from the peer.
    Trust = 17,
    /// Headless host to trusted device: "someone asks to use this host".
    ApprovalRequest = 18,
    /// Trusted device to headless host: the signed answer.
    Approval = 19,
    /// Viewer to host: "I want to send these files" (plan 06 C, type 20).
    FileOffer = 20,
    /// Host to viewer: accept or refuse the offer (type 21).
    FileReply = 21,
    /// Viewer to host: one chunk of one file (type 22).
    FileData = 22,
    /// Host to viewer: bytes written since the last grant (type 23).
    FileCredit = 23,
    /// Either direction: stop the transfer (type 24).
    FileCancel = 24,
    /// Host to viewer: the transfer ended (type 25).
    FileDone = 25,
    /// Viewer opens one extra display stream (plan 16, type 31).
    StreamOpen = 31,
    /// Host answers an extra-stream request (type 32).
    StreamAck = 32,
    /// Either side closes one extra stream (type 33).
    StreamClose = 33,
    /// Host to viewer: where the cursor is and whether the game has taken it
    /// (plan 10, type 26).
    CursorUpdate = 26,
    /// Host cursor image (plan 10, type 27).
    CursorShape = 27,
    /// One input event mirrored on TCP with its UDP sequence (type 28).
    InputSeq = 28,
    /// Host to trusted device: the 32-byte advertising key (plan 14, type 29).
    AdvKey = 29,
    /// Multi-touch contact event from a touch screen or classroom panel (type 34, Phase 2 D5).
    Touch = 34,
    /// Pen event with pressure, tilt, and buttons from a tablet or panel (type 35, Phase 2 D5).
    Pen = 35,
    /// Host to viewer: short-lived 32-byte resumption token (type 36, Phase 2 D8 / SC2).
    ResumeToken = 36,
    /// Viewer to host: resumption request carrying the 32-byte token (type 37, Phase 2 D8 / SC2).
    Resume = 37,
    /// Viewer to host: a physical pad appeared (Phase 3 plan 03, type 38).
    PadAttach = 38,
    /// Viewer to host: a physical pad went away (type 39).
    PadDetach = 39,
    /// Host to viewer: which player slot a pad got (type 40).
    PadAssign = 40,
    /// Host to viewer: rumble, on TCP when the UDP path is blocked (type 41).
    Rumble = 41,
    /// Either peer: signed device name update (type 42, Task 28).
    NameUpdate = 42,
    /// Saved peer to peer: request promotion to My Devices (type 43, Task 27).
    TierUpgradeRequest = 43,
    /// Peer to requester: signed acceptance of promotion to My Devices (type 44, Task 27).
    TierUpgradeAccept = 44,
    /// First message each way on a Drop connection (type 45, Task 29).
    DropHello = 45,
    /// Drop sender: the gesture started or was let go (type 46).
    DropNear = 46,
    /// Drop sender: where the photo is, for drawing only (type 47).
    DropMotion = 47,
    /// Drop sender: a small JPEG of the first item (type 48).
    DropPreview = 48,
    /// Drop sender: asks to show its own screen on the other device (type 49).
    DropShow = 49,
    /// Drop receiver: the person's answer to `dropShow` (type 50).
    DropShowReply = 50,
    /// First packet on a trusted connection. Version 1 requests Opus only.
    Listen = 51,
    /// Personal device battery reply.
    Battery = 52,
    /// Personal device request, challenge and reply.
    DeviceAction = 53,
    /// Read a locally published personal share.
    SharedItem = 54,
    /// Either side: a picture on the clipboard, one PNG or JPEG file. Only to a
    /// peer that said it takes them (see `clipboard_picture`).
    ClipboardPicture = 55,
    ClipboardReady = 56,
    ClipboardAnnounce = 57,
    ClipboardPull = 58,
    ClipboardText = 59,
    ClipboardGone = 60,
}

impl PacketType {
    /// Wire byte for this packet type.
    #[must_use]
    pub const fn wire_id(self) -> u8 {
        self as u8
    }

    /// Lower-case name used by logs and the conformance corpus.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::HelloAck => "helloAck",
            Self::Video => "video",
            Self::Mouse => "mouse",
            Self::Key => "key",
            Self::Control => "control",
            Self::Ping => "ping",
            Self::Pong => "pong",
            Self::Nack => "nack",
            Self::Feedback => "feedback",
            Self::Timing => "timing",
            Self::Capabilities => "capabilities",
            Self::Audio => "audio",
            Self::Clipboard => "clipboard",
            Self::Notice => "notice",
            Self::Gamepad => "gamepad",
            Self::Trust => "trust",
            Self::ApprovalRequest => "approvalRequest",
            Self::Approval => "approval",
            Self::FileOffer => "fileOffer",
            Self::FileReply => "fileReply",
            Self::FileData => "fileData",
            Self::FileCredit => "fileCredit",
            Self::FileCancel => "fileCancel",
            Self::FileDone => "fileDone",
            Self::StreamOpen => "streamOpen",
            Self::StreamAck => "streamAck",
            Self::StreamClose => "streamClose",
            Self::CursorUpdate => "cursorUpdate",
            Self::CursorShape => "cursorShape",
            Self::InputSeq => "inputSeq",
            Self::AdvKey => "advKey",
            Self::Touch => "touch",
            Self::Pen => "pen",
            Self::ResumeToken => "resumeToken",
            Self::Resume => "resume",
            Self::PadAttach => "padAttach",
            Self::PadDetach => "padDetach",
            Self::PadAssign => "padAssign",
            Self::Rumble => "rumble",
            Self::NameUpdate => "nameUpdate",
            Self::TierUpgradeRequest => "tierUpgradeRequest",
            Self::TierUpgradeAccept => "tierUpgradeAccept",
            Self::DropHello => "dropHello",
            Self::DropNear => "dropNear",
            Self::DropMotion => "dropMotion",
            Self::DropPreview => "dropPreview",
            Self::DropShow => "dropShow",
            Self::DropShowReply => "dropShowReply",
            Self::Listen => "listen",
            Self::Battery => "battery",
            Self::DeviceAction => "deviceAction",
            Self::SharedItem => "sharedItem",
            Self::ClipboardPicture => "clipboardPicture",
            Self::ClipboardReady => "clipboardReady",
            Self::ClipboardAnnounce => "clipboardAnnounce",
            Self::ClipboardPull => "clipboardPull",
            Self::ClipboardText => "clipboardText",
            Self::ClipboardGone => "clipboardGone",
        }
    }

    /// Map a wire byte to a known type without rejecting unknown values.
    #[must_use]
    pub const fn from_wire(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            2 => Some(Self::HelloAck),
            3 => Some(Self::Video),
            4 => Some(Self::Mouse),
            5 => Some(Self::Key),
            6 => Some(Self::Control),
            7 => Some(Self::Ping),
            8 => Some(Self::Pong),
            9 => Some(Self::Nack),
            10 => Some(Self::Feedback),
            11 => Some(Self::Timing),
            12 => Some(Self::Capabilities),
            13 => Some(Self::Audio),
            14 => Some(Self::Clipboard),
            15 => Some(Self::Notice),
            16 => Some(Self::Gamepad),
            17 => Some(Self::Trust),
            18 => Some(Self::ApprovalRequest),
            19 => Some(Self::Approval),
            20 => Some(Self::FileOffer),
            21 => Some(Self::FileReply),
            22 => Some(Self::FileData),
            23 => Some(Self::FileCredit),
            24 => Some(Self::FileCancel),
            25 => Some(Self::FileDone),
            31 => Some(Self::StreamOpen),
            32 => Some(Self::StreamAck),
            33 => Some(Self::StreamClose),
            26 => Some(Self::CursorUpdate),
            27 => Some(Self::CursorShape),
            28 => Some(Self::InputSeq),
            29 => Some(Self::AdvKey),
            34 => Some(Self::Touch),
            35 => Some(Self::Pen),
            36 => Some(Self::ResumeToken),
            37 => Some(Self::Resume),
            38 => Some(Self::PadAttach),
            39 => Some(Self::PadDetach),
            40 => Some(Self::PadAssign),
            41 => Some(Self::Rumble),
            42 => Some(Self::NameUpdate),
            43 => Some(Self::TierUpgradeRequest),
            44 => Some(Self::TierUpgradeAccept),
            45 => Some(Self::DropHello),
            46 => Some(Self::DropNear),
            47 => Some(Self::DropMotion),
            48 => Some(Self::DropPreview),
            49 => Some(Self::DropShow),
            50 => Some(Self::DropShowReply),
            51 => Some(Self::Listen),
            52 => Some(Self::Battery),
            53 => Some(Self::DeviceAction),
            54 => Some(Self::SharedItem),
            55 => Some(Self::ClipboardPicture),
            56 => Some(Self::ClipboardReady),
            57 => Some(Self::ClipboardAnnounce),
            58 => Some(Self::ClipboardPull),
            59 => Some(Self::ClipboardText),
            60 => Some(Self::ClipboardGone),
            _ => None,
        }
    }
}

impl TryFrom<u8> for PacketType {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_wire(value).ok_or(ProtocolError::UnknownType(value))
    }
}

impl From<PacketType> for u8 {
    fn from(kind: PacketType) -> Self {
        kind.wire_id()
    }
}

// Free `TYPE_*` bytes predate [`PacketType`] and are what the Windows host and
// the Tauri viewer still import. Keep them equal to the enum discriminants;
// `type_constants_match_the_enum` enforces that.
pub const TYPE_HELLO: u8 = PacketType::Hello.wire_id();
pub const TYPE_ACK: u8 = PacketType::HelloAck.wire_id();
pub const TYPE_VIDEO: u8 = PacketType::Video.wire_id();
pub const TYPE_MOUSE: u8 = PacketType::Mouse.wire_id();
pub const TYPE_KEY: u8 = PacketType::Key.wire_id();
pub const TYPE_CONTROL: u8 = PacketType::Control.wire_id();
pub const TYPE_PING: u8 = PacketType::Ping.wire_id();
pub const TYPE_PONG: u8 = PacketType::Pong.wire_id();
pub const TYPE_NACK: u8 = PacketType::Nack.wire_id();
pub const TYPE_FEEDBACK: u8 = PacketType::Feedback.wire_id();
pub const TYPE_TIMING: u8 = PacketType::Timing.wire_id();
pub const TYPE_CAPABILITIES: u8 = PacketType::Capabilities.wire_id();
pub const TYPE_AUDIO: u8 = PacketType::Audio.wire_id();
pub const TYPE_CLIPBOARD: u8 = PacketType::Clipboard.wire_id();
pub const TYPE_NOTICE: u8 = PacketType::Notice.wire_id();
pub const TYPE_GAMEPAD: u8 = PacketType::Gamepad.wire_id();
pub const TYPE_TRUST: u8 = PacketType::Trust.wire_id();
pub const TYPE_APPROVAL_REQUEST: u8 = PacketType::ApprovalRequest.wire_id();
pub const TYPE_APPROVAL: u8 = PacketType::Approval.wire_id();
/// One input event mirrored on TCP with its UDP sequence (plan 10, type 28).
pub const TYPE_INPUT_SEQ: u8 = PacketType::InputSeq.wire_id();
/// File transfer, viewer → host: the offer (plan 06, section C).
pub const TYPE_FILE_OFFER: u8 = PacketType::FileOffer.wire_id();
/// File transfer, host → viewer: the offer's answer and the first credit.
pub const TYPE_FILE_REPLY: u8 = PacketType::FileReply.wire_id();
/// File transfer, viewer → host: one chunk.
pub const TYPE_FILE_DATA: u8 = PacketType::FileData.wire_id();
/// File transfer, host → viewer: replacement credit.
pub const TYPE_FILE_CREDIT: u8 = PacketType::FileCredit.wire_id();
/// File transfer, either direction: stop.
pub const TYPE_FILE_CANCEL: u8 = PacketType::FileCancel.wire_id();
/// File transfer, host → viewer: final status.
pub const TYPE_FILE_DONE: u8 = PacketType::FileDone.wire_id();
/// Plan 14: host → trusted device, the 32-byte advertising key.
pub const TYPE_ADV_KEY: u8 = PacketType::AdvKey.wire_id();
/// Multi-touch contact event (Phase 2 D5).
pub const TYPE_TOUCH: u8 = PacketType::Touch.wire_id();
/// Pen digitizer event (Phase 2 D5).
pub const TYPE_PEN: u8 = PacketType::Pen.wire_id();
/// Host to viewer: short-lived 32-byte resumption token (Phase 2 D8 / SC2).
pub const TYPE_RESUME_TOKEN: u8 = PacketType::ResumeToken.wire_id();
/// Viewer to host: resumption request carrying the 32-byte token (Phase 2 D8 / SC2).
pub const TYPE_RESUME: u8 = PacketType::Resume.wire_id();
/// Viewer to host: a physical pad appeared (Phase 3 plan 03).
pub const TYPE_PAD_ATTACH: u8 = PacketType::PadAttach.wire_id();
/// Viewer to host: a physical pad went away (Phase 3 plan 03).
pub const TYPE_PAD_DETACH: u8 = PacketType::PadDetach.wire_id();
/// Host to viewer: which player slot a pad got (Phase 3 plan 03).
pub const TYPE_PAD_ASSIGN: u8 = PacketType::PadAssign.wire_id();
/// Host to viewer: rumble, on TCP when the UDP path is blocked (Phase 3 plan 03).
pub const TYPE_RUMBLE: u8 = PacketType::Rumble.wire_id();
/// Signed device name update (Task 28).
pub const TYPE_NAME_UPDATE: u8 = PacketType::NameUpdate.wire_id();
/// Saved -> My Devices promotion request (Task 27).
pub const TYPE_TIER_UPGRADE_REQUEST: u8 = PacketType::TierUpgradeRequest.wire_id();
/// Saved -> My Devices signed promotion acceptance (Task 27).
pub const TYPE_TIER_UPGRADE_ACCEPT: u8 = PacketType::TierUpgradeAccept.wire_id();
/// First message each way on a Drop connection (Task 29).
pub const TYPE_DROP_HELLO: u8 = PacketType::DropHello.wire_id();
/// Drop sender: the gesture started or was let go (Task 29).
pub const TYPE_DROP_NEAR: u8 = PacketType::DropNear.wire_id();
/// Drop sender: where the photo is, for drawing only (Task 29).
pub const TYPE_DROP_MOTION: u8 = PacketType::DropMotion.wire_id();
/// Drop sender: a small JPEG of the first item (Task 29).
pub const TYPE_DROP_PREVIEW: u8 = PacketType::DropPreview.wire_id();
/// Drop sender: asks to show its own screen on the other device (Task 29).
pub const TYPE_DROP_SHOW: u8 = PacketType::DropShow.wire_id();
/// Drop receiver: the person's answer to `dropShow` (Task 29).
pub const TYPE_DROP_SHOW_REPLY: u8 = PacketType::DropShowReply.wire_id();
/// Personal device battery reply.
pub const TYPE_BATTERY: u8 = PacketType::Battery.wire_id();
/// Read-only personal share.
pub const TYPE_SHARED_ITEM: u8 = PacketType::SharedItem.wire_id();
/// Challenged personal-device action.
pub const TYPE_DEVICE_ACTION: u8 = PacketType::DeviceAction.wire_id();
/// Request and acceptance both carry exactly the byte 1. Only audio follows.
pub const TYPE_LISTEN: u8 = PacketType::Listen.wire_id();
/// Either side: a picture on the clipboard.
pub const TYPE_CLIPBOARD_PICTURE: u8 = PacketType::ClipboardPicture.wire_id();
pub const TYPE_CLIPBOARD_READY: u8 = PacketType::ClipboardReady.wire_id();
pub const TYPE_CLIPBOARD_ANNOUNCE: u8 = PacketType::ClipboardAnnounce.wire_id();
pub const TYPE_CLIPBOARD_PULL: u8 = PacketType::ClipboardPull.wire_id();
pub const TYPE_CLIPBOARD_TEXT: u8 = PacketType::ClipboardText.wire_id();
pub const TYPE_CLIPBOARD_GONE: u8 = PacketType::ClipboardGone.wire_id();

/// Decoded OYN1 header.
///
/// `raw_type` is kept as a byte so an unassigned future type is forwarded
/// unchanged. Use [`PacketHeader::packet_type`] when a strict enum is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketHeader {
    /// Wire packet type. Unknown values are preserved.
    pub raw_type: u8,
    pub flags: u8,
    /// Senders write zero; receivers ignore non-zero values.
    pub reserved: u16,
    /// Advisory per-sender counter; receivers ignore it.
    pub sequence: u32,
    pub payload_len: u32,
}

impl PacketHeader {
    /// Build a header for a known packet type.
    #[must_use]
    pub const fn new(
        kind: PacketType,
        flags: u8,
        reserved: u16,
        sequence: u32,
        payload_len: u32,
    ) -> Self {
        Self {
            raw_type: kind.wire_id(),
            flags,
            reserved,
            sequence,
            payload_len,
        }
    }

    /// Build a header from a raw wire type, for forwarding unknown types.
    #[must_use]
    pub const fn from_raw(
        raw_type: u8,
        flags: u8,
        reserved: u16,
        sequence: u32,
        payload_len: u32,
    ) -> Self {
        Self {
            raw_type,
            flags,
            reserved,
            sequence,
            payload_len,
        }
    }

    /// Strict mapping from the wire byte to [`PacketType`].
    ///
    /// # Errors
    ///
    /// `unknown_type` for an unassigned wire value.
    pub fn packet_type(self) -> Result<PacketType, ProtocolError> {
        PacketType::try_from(self.raw_type)
    }

    /// Convert the declared length to `usize`, rejecting values above
    /// [`MAX_OYN1_PAYLOAD`]. [`decode_header`] only returns headers that pass.
    ///
    /// # Errors
    ///
    /// `length_exceeds_max` when the declared payload is too large.
    pub fn payload_len_usize(self) -> Result<usize, ProtocolError> {
        let length = usize::try_from(self.payload_len)
            .map_err(|_| ProtocolError::LengthExceedsMax(usize::MAX))?;
        if length > MAX_OYN1_PAYLOAD {
            return Err(ProtocolError::LengthExceedsMax(length));
        }
        Ok(length)
    }
}

/// One decoded frame that borrows its payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub header: PacketHeader,
    pub payload: &'a [u8],
    /// Bytes occupied by this frame, including the header. The caller advances
    /// by this amount; trailing bytes are not part of the payload.
    pub consumed: usize,
}

/// Decode a 16-byte OYN1 header.
///
/// Unknown packet types are accepted. A declared payload above
/// [`MAX_OYN1_PAYLOAD`] is rejected here, before any caller allocates.
///
/// # Errors
///
/// `bad_magic`, `truncated`, or `length_exceeds_max`.
pub fn decode_header(bytes: &[u8]) -> Result<PacketHeader, ProtocolError> {
    if bytes.len() < HEADER_SIZE {
        return Err(ProtocolError::Truncated {
            needed: HEADER_SIZE,
            actual: bytes.len(),
        });
    }
    let magic = bytes.get(0..MAGIC.len()).ok_or(ProtocolError::Truncated {
        needed: MAGIC.len(),
        actual: bytes.len(),
    })?;
    if magic != MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    let header = PacketHeader::from_raw(
        byte_at(bytes, 4)?,
        byte_at(bytes, 5)?,
        be_u16(bytes, 6)?,
        be_u32(bytes, 8)?,
        be_u32(bytes, 12)?,
    );
    // Validate the length here so no adapter can allocate an oversized frame.
    header.payload_len_usize()?;
    Ok(header)
}

/// Decode one frame, ignoring bytes after it.
///
/// The returned [`Frame::consumed`] is `16 + payload_len`. A stream reader
/// must read exactly that many bytes; a buffer reader advances by it.
///
/// # Errors
///
/// The header errors from [`decode_header`], or `truncated` when the buffer
/// holds fewer than the declared payload bytes.
pub fn decode_frame(bytes: &[u8]) -> Result<Frame<'_>, ProtocolError> {
    let header = decode_header(bytes)?;
    let payload_len = header.payload_len_usize()?;
    let total = HEADER_SIZE
        .checked_add(payload_len)
        .ok_or(ProtocolError::LengthExceedsMax(payload_len))?;
    if bytes.len() < total {
        return Err(ProtocolError::Truncated {
            needed: total,
            actual: bytes.len(),
        });
    }
    let payload = bytes
        .get(HEADER_SIZE..total)
        .ok_or(ProtocolError::Truncated {
            needed: total,
            actual: bytes.len(),
        })?;
    Ok(Frame {
        header,
        payload,
        consumed: total,
    })
}

/// Decode one frame and reject any bytes after it.
///
/// # Errors
///
/// The errors from [`decode_frame`], plus `payload_length_mismatch` when the
/// buffer is longer than the declared frame.
pub fn decode_frame_exact(bytes: &[u8]) -> Result<Frame<'_>, ProtocolError> {
    let frame = decode_frame(bytes)?;
    if frame.consumed != bytes.len() {
        return Err(ProtocolError::PayloadLengthMismatch {
            expected: frame.consumed,
            actual: bytes.len(),
        });
    }
    Ok(frame)
}

/// Encode one frame with a zero reserved field and zero sequence.
///
/// # Errors
///
/// `length_exceeds_max` when the payload does not fit the wire limit.
pub fn encode_frame(kind: PacketType, flags: u8, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    encode_frame_raw(kind.wire_id(), flags, payload)
}

/// Encode one frame with an explicit raw wire type.
///
/// This is the forward-compatible encoder: an unknown type is written as-is.
///
/// # Errors
///
/// `length_exceeds_max` when the payload does not fit the wire limit.
pub fn encode_frame_raw(raw_type: u8, flags: u8, payload: &[u8]) -> Result<Vec<u8>, ProtocolError> {
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| ProtocolError::LengthExceedsMax(payload.len()))?;
    let header = PacketHeader::from_raw(raw_type, flags, 0, 0, payload_len);
    encode_frame_with_header(header, payload)
}

/// Encode one frame with full header control.
///
/// `header.payload_len` must equal `payload.len()` so a caller cannot write a
/// header that disagrees with the bytes that follow.
///
/// # Errors
///
/// `payload_length_mismatch`, `length_exceeds_max`, or `buffer_too_small`.
pub fn encode_frame_with_header(
    header: PacketHeader,
    payload: &[u8],
) -> Result<Vec<u8>, ProtocolError> {
    let declared = usize::try_from(header.payload_len)
        .map_err(|_| ProtocolError::LengthExceedsMax(usize::MAX))?;
    if declared != payload.len() {
        return Err(ProtocolError::PayloadLengthMismatch {
            expected: declared,
            actual: payload.len(),
        });
    }
    if payload.len() > MAX_OYN1_PAYLOAD {
        return Err(ProtocolError::LengthExceedsMax(payload.len()));
    }
    let total = HEADER_SIZE
        .checked_add(payload.len())
        .ok_or(ProtocolError::LengthExceedsMax(payload.len()))?;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&MAGIC);
    out.push(header.raw_type);
    out.push(header.flags);
    out.extend_from_slice(&header.reserved.to_be_bytes());
    out.extend_from_slice(&header.sequence.to_be_bytes());
    out.extend_from_slice(&header.payload_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Encode one frame into a caller-provided buffer.
///
/// Returns the number of bytes written. The buffer must hold
/// `HEADER_SIZE + payload.len()` bytes; the rest is untouched.
///
/// # Errors
///
/// `payload_length_mismatch`, `length_exceeds_max`, or `buffer_too_small`.
pub fn encode_into(
    destination: &mut [u8],
    header: PacketHeader,
    payload: &[u8],
) -> Result<usize, ProtocolError> {
    let declared = usize::try_from(header.payload_len)
        .map_err(|_| ProtocolError::LengthExceedsMax(usize::MAX))?;
    if declared != payload.len() {
        return Err(ProtocolError::PayloadLengthMismatch {
            expected: declared,
            actual: payload.len(),
        });
    }
    if payload.len() > MAX_OYN1_PAYLOAD {
        return Err(ProtocolError::LengthExceedsMax(payload.len()));
    }
    let total = HEADER_SIZE
        .checked_add(payload.len())
        .ok_or(ProtocolError::LengthExceedsMax(payload.len()))?;
    let available = destination.len();
    if available < total {
        return Err(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        });
    }
    let payload_len =
        u32::try_from(payload.len()).map_err(|_| ProtocolError::LengthExceedsMax(payload.len()))?;
    let magic = destination
        .get_mut(0..MAGIC.len())
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    magic.copy_from_slice(&MAGIC);
    let kind = destination
        .get_mut(4)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    *kind = header.raw_type;
    let flags = destination
        .get_mut(5)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    *flags = header.flags;
    let reserved = destination
        .get_mut(6..8)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    reserved.copy_from_slice(&header.reserved.to_be_bytes());
    let sequence = destination
        .get_mut(8..12)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    sequence.copy_from_slice(&header.sequence.to_be_bytes());
    let length = destination
        .get_mut(12..16)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    length.copy_from_slice(&payload_len.to_be_bytes());
    let body = destination
        .get_mut(HEADER_SIZE..total)
        .ok_or(ProtocolError::BufferTooSmall {
            needed: total,
            available,
        })?;
    body.copy_from_slice(payload);
    Ok(total)
}

/// Infallible frame writer used on hot host paths where the payload is already
/// known to fit the 16 MiB limit.
///
/// It keeps the historic `packet(kind, flags, payload) -> Vec<u8>` shape used
/// by `windows-host`. Prefer [`encode_frame`] at untrusted boundaries.
#[must_use]
pub fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(&MAGIC);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    out.extend_from_slice(payload);
    out
}

fn byte_at(bytes: &[u8], offset: usize) -> Result<u8, ProtocolError> {
    bytes.get(offset).copied().ok_or(ProtocolError::Truncated {
        needed: offset.saturating_add(1),
        actual: bytes.len(),
    })
}

fn be_u16(bytes: &[u8], offset: usize) -> Result<u16, ProtocolError> {
    let end = offset.saturating_add(2);
    let slice = bytes.get(offset..end).ok_or(ProtocolError::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    let value: [u8; 2] = slice.try_into().map_err(|_| ProtocolError::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    Ok(u16::from_be_bytes(value))
}

fn be_u32(bytes: &[u8], offset: usize) -> Result<u32, ProtocolError> {
    let end = offset.saturating_add(4);
    let slice = bytes.get(offset..end).ok_or(ProtocolError::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    let value: [u8; 4] = slice.try_into().map_err(|_| ProtocolError::Truncated {
        needed: end,
        actual: bytes.len(),
    })?;
    Ok(u32::from_be_bytes(value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn header_bytes(kind: u8, flags: u8, reserved: u16, sequence: u32, length: u32) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_SIZE);
        bytes.extend_from_slice(&MAGIC);
        bytes.push(kind);
        bytes.push(flags);
        bytes.extend_from_slice(&reserved.to_be_bytes());
        bytes.extend_from_slice(&sequence.to_be_bytes());
        bytes.extend_from_slice(&length.to_be_bytes());
        bytes
    }

    #[test]
    fn every_named_type_maps_both_ways() {
        for id in 1..=25 {
            let kind = PacketType::from_wire(id).expect("known type");
            assert_eq!(kind.wire_id(), id);
            assert_eq!(u8::from(kind), id);
            assert_eq!(PacketType::try_from(id).expect("known"), kind);
        }
        for id in [
            27, 28, 29, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48,
        ] {
            let kind = PacketType::from_wire(id).expect("known type");
            assert_eq!(kind.wire_id(), id);
            assert_eq!(u8::from(kind), id);
            assert_eq!(PacketType::try_from(id).expect("known"), kind);
        }
    }

    #[test]
    fn type_29_is_the_advertising_key() {
        assert_eq!(PacketType::AdvKey.wire_id(), 29);
        assert_eq!(PacketType::AdvKey.name(), "advKey");
        assert_eq!(PacketType::try_from(29), Ok(PacketType::AdvKey));
        assert_eq!(TYPE_ADV_KEY, 29);
    }

    #[test]
    fn type_constants_match_the_enum() {
        let constants = [
            (TYPE_HELLO, PacketType::Hello),
            (TYPE_ACK, PacketType::HelloAck),
            (TYPE_VIDEO, PacketType::Video),
            (TYPE_MOUSE, PacketType::Mouse),
            (TYPE_KEY, PacketType::Key),
            (TYPE_CONTROL, PacketType::Control),
            (TYPE_PING, PacketType::Ping),
            (TYPE_PONG, PacketType::Pong),
            (TYPE_NACK, PacketType::Nack),
            (TYPE_FEEDBACK, PacketType::Feedback),
            (TYPE_TIMING, PacketType::Timing),
            (TYPE_CAPABILITIES, PacketType::Capabilities),
            (TYPE_AUDIO, PacketType::Audio),
            (TYPE_CLIPBOARD, PacketType::Clipboard),
            (TYPE_NOTICE, PacketType::Notice),
            (TYPE_GAMEPAD, PacketType::Gamepad),
            (TYPE_TRUST, PacketType::Trust),
            (TYPE_APPROVAL_REQUEST, PacketType::ApprovalRequest),
            (TYPE_APPROVAL, PacketType::Approval),
            (TYPE_FILE_OFFER, PacketType::FileOffer),
            (TYPE_FILE_REPLY, PacketType::FileReply),
            (TYPE_FILE_DATA, PacketType::FileData),
            (TYPE_FILE_CREDIT, PacketType::FileCredit),
            (TYPE_FILE_CANCEL, PacketType::FileCancel),
            (TYPE_FILE_DONE, PacketType::FileDone),
            (TYPE_ADV_KEY, PacketType::AdvKey),
            (TYPE_PAD_ATTACH, PacketType::PadAttach),
            (TYPE_PAD_DETACH, PacketType::PadDetach),
            (TYPE_PAD_ASSIGN, PacketType::PadAssign),
            (TYPE_RUMBLE, PacketType::Rumble),
            (TYPE_NAME_UPDATE, PacketType::NameUpdate),
            (TYPE_TIER_UPGRADE_REQUEST, PacketType::TierUpgradeRequest),
            (TYPE_TIER_UPGRADE_ACCEPT, PacketType::TierUpgradeAccept),
            (TYPE_DROP_HELLO, PacketType::DropHello),
            (TYPE_DROP_NEAR, PacketType::DropNear),
            (TYPE_DROP_MOTION, PacketType::DropMotion),
            (TYPE_DROP_PREVIEW, PacketType::DropPreview),
            (TYPE_DROP_SHOW, PacketType::DropShow),
            (TYPE_DROP_SHOW_REPLY, PacketType::DropShowReply),
            (TYPE_LISTEN, PacketType::Listen),
            (TYPE_BATTERY, PacketType::Battery),
            (TYPE_DEVICE_ACTION, PacketType::DeviceAction),
            (TYPE_SHARED_ITEM, PacketType::SharedItem),
            (TYPE_CLIPBOARD_PICTURE, PacketType::ClipboardPicture),
            (TYPE_CLIPBOARD_READY, PacketType::ClipboardReady),
            (TYPE_CLIPBOARD_ANNOUNCE, PacketType::ClipboardAnnounce),
            (TYPE_CLIPBOARD_PULL, PacketType::ClipboardPull),
            (TYPE_CLIPBOARD_TEXT, PacketType::ClipboardText),
            (TYPE_CLIPBOARD_GONE, PacketType::ClipboardGone),
        ];
        for (value, kind) in constants {
            assert_eq!(value, kind.wire_id(), "{kind:?}");
        }
    }

    #[test]
    fn unknown_packet_type_is_rejected_only_by_the_strict_parser() {
        let bytes = header_bytes(0xfe, 0, 0, 0, 3);
        let header = decode_header(&bytes).expect("framing accepts unknown types");
        assert_eq!(header.raw_type, 0xfe);
        assert_eq!(header.packet_type(), Err(ProtocolError::UnknownType(0xfe)));
        assert_eq!(
            PacketType::try_from(0xfe),
            Err(ProtocolError::UnknownType(0xfe))
        );
    }

    #[test]
    fn header_roundtrips_all_fields() {
        let bytes = header_bytes(16, 0x5a, 0x1234, 0xdead_beef, 13);
        let header = decode_header(&bytes).expect("valid header");
        assert_eq!(header.raw_type, 16);
        assert_eq!(header.packet_type(), Ok(PacketType::Gamepad));
        assert_eq!(header.flags, 0x5a);
        assert_eq!(header.reserved, 0x1234);
        assert_eq!(header.sequence, 0xdead_beef);
        assert_eq!(header.payload_len, 13);

        let encoded = encode_frame_with_header(header, &[7; 13]).expect("encode");
        assert_eq!(
            encoded.get(..HEADER_SIZE).expect("prefix"),
            bytes.as_slice()
        );
        assert_eq!(encoded.len(), HEADER_SIZE + 13);
    }

    #[test]
    fn rejects_short_and_bad_magic_headers() {
        assert_eq!(
            decode_header(&[]),
            Err(ProtocolError::Truncated {
                needed: HEADER_SIZE,
                actual: 0
            })
        );
        assert_eq!(
            decode_header(&[0; 15]),
            Err(ProtocolError::Truncated {
                needed: HEADER_SIZE,
                actual: 15
            })
        );
        let mut bytes = header_bytes(1, 0, 0, 0, 0);
        bytes[0] = b'X';
        assert_eq!(decode_header(&bytes), Err(ProtocolError::BadMagic));
    }

    #[test]
    fn rejects_oversized_declared_length_before_payload_allocation() {
        let bytes = header_bytes(3, 0, 0, 0, 16 * 1024 * 1024 + 1);
        assert_eq!(
            decode_header(&bytes),
            Err(ProtocolError::LengthExceedsMax(16 * 1024 * 1024 + 1))
        );
        assert!(matches!(
            decode_frame(&bytes),
            Err(ProtocolError::LengthExceedsMax(_))
        ));
    }

    #[test]
    fn accepts_the_exact_maximum_length_but_requires_the_payload() {
        let bytes = header_bytes(3, 0, 0, 0, 16 * 1024 * 1024);
        let header = decode_header(&bytes).expect("maximum is valid");
        assert_eq!(header.payload_len_usize().expect("fits"), 16_777_216);
        assert_eq!(
            decode_frame(&bytes),
            Err(ProtocolError::Truncated {
                needed: HEADER_SIZE + 16 * 1024 * 1024,
                actual: HEADER_SIZE
            })
        );
    }

    #[test]
    fn rejects_truncated_payloads() {
        let mut bytes = header_bytes(3, 0, 0, 0, 4);
        bytes.extend_from_slice(&[1, 2]);
        assert_eq!(
            decode_frame(&bytes),
            Err(ProtocolError::Truncated {
                needed: HEADER_SIZE + 4,
                actual: HEADER_SIZE + 2
            })
        );
    }

    #[test]
    fn frame_decode_ignores_trailing_bytes_and_reports_consumed() {
        let mut bytes = header_bytes(7, 0, 0, 0, 8);
        bytes.extend_from_slice(&42u64.to_be_bytes());
        bytes.extend_from_slice(&[0xaa, 0xbb]);
        let frame = decode_frame(&bytes).expect("first frame");
        assert_eq!(frame.payload, &42u64.to_be_bytes());
        assert_eq!(frame.consumed, HEADER_SIZE + 8);
        assert_eq!(
            decode_frame_exact(&bytes),
            Err(ProtocolError::PayloadLengthMismatch {
                expected: HEADER_SIZE + 8,
                actual: HEADER_SIZE + 10
            })
        );
    }

    #[test]
    fn decodes_two_concatenated_frames() {
        let first = encode_frame(PacketType::Ping, 0, &7u64.to_be_bytes()).expect("ping");
        let second = encode_frame(PacketType::Pong, 0, &[9; 24]).expect("pong");
        let mut bytes = first;
        bytes.extend_from_slice(&second);

        let frame = decode_frame(&bytes).expect("first");
        assert_eq!(frame.header.packet_type(), Ok(PacketType::Ping));
        assert_eq!(frame.consumed, HEADER_SIZE + 8);
        let rest = bytes.get(frame.consumed..).expect("rest");
        let next = decode_frame_exact(rest).expect("second");
        assert_eq!(next.header.packet_type(), Ok(PacketType::Pong));
        assert_eq!(next.payload.len(), 24);
    }

    #[test]
    fn encode_rejects_header_length_mismatch() {
        let header = PacketHeader::new(PacketType::Video, 0, 0, 0, 9);
        assert_eq!(
            encode_frame_with_header(header, &[0; 4]),
            Err(ProtocolError::PayloadLengthMismatch {
                expected: 9,
                actual: 4
            })
        );
    }

    #[test]
    fn encode_into_reports_a_short_buffer() {
        let header = PacketHeader::new(PacketType::Ping, 0, 0, 0, 8);
        let mut out = [0u8; 20];
        assert_eq!(
            encode_into(&mut out, header, &[0; 8]),
            Err(ProtocolError::BufferTooSmall {
                needed: 24,
                available: 20
            })
        );
        assert_eq!(&out, &[0; 20], "a short buffer is left untouched");
    }

    #[test]
    fn infallible_packet_writer_matches_encode_frame() {
        let payload = [1, 2, 3, 4];
        assert_eq!(
            packet(PacketType::Ping.wire_id(), 5, &payload),
            encode_frame(PacketType::Ping, 5, &payload).expect("encode")
        );
    }

    #[test]
    fn error_codes_are_stable() {
        assert_eq!(ProtocolError::BadMagic.code(), "bad_magic");
        assert_eq!(
            ProtocolError::Truncated {
                needed: 1,
                actual: 0
            }
            .code(),
            "truncated"
        );
        assert_eq!(ProtocolError::UnknownType(9).code(), "unknown_type");
        assert_eq!(
            ProtocolError::LengthExceedsMax(1).code(),
            "length_exceeds_max"
        );
        assert_eq!(
            ProtocolError::PayloadLengthMismatch {
                expected: 1,
                actual: 2
            }
            .code(),
            "payload_length_mismatch"
        );
        assert_eq!(
            ProtocolError::BufferTooSmall {
                needed: 1,
                available: 0
            }
            .code(),
            "buffer_too_small"
        );
    }
}
