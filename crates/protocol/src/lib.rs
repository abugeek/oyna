//! Sans-IO OYN1 protocol and Phase 1 message codecs.
//!
//! This crate is the single Rust description of the bytes on the OYN1 control
//! connection and of the new Phase 1 messages layered on it. It owns no
//! sockets, no async runtime, and no Tauri types, so every host and viewer can
//! share one encoder/decoder. The wire specification is
//! `docs/design/oyn1-wire.md`; the checked-in golden corpus is
//! `tests/conformance/oyn1-vectors.json`.
//!
//! Everything is `alloc`-only so the crate can be built for targets without
//! `std`. Errors are [`ProtocolError`] values; no decoder panics on untrusted
//! input.

#![cfg_attr(not(test), no_std)]

extern crate alloc;
// `std` is needed only by the Unix file sink (`files::fs_unix`) and by tests;
// the codecs and the sans-IO receiver stay alloc-only. A host without std
// builds this crate with `default-features = false`.
#[cfg(any(test, feature = "std"))]
extern crate std;

pub mod adv_key;
pub mod audio;
pub mod capabilities;
pub mod clipboard;
pub mod clipboard_picture;
pub mod control;
pub mod display;
pub mod drop;
pub mod files;
pub mod gamepad;
pub mod header;
pub mod hello;
pub mod input;
pub mod input_udp;
pub mod mode;
pub mod resume;
pub mod streams;
pub mod timing;
pub mod universal_clipboard;
pub mod vectors;
pub mod video;
pub(crate) mod wire;

use thiserror::Error;

pub use input_udp::{
    CURSOR_FLAG_POSITION_ONLY, CURSOR_FLAG_VISIBLE, CursorCapability, CursorShape, CursorUpdate,
    InputAck, InputBatch, InputEvent, MAX_CURSOR_SIDE, MAX_INPUT_BATCH, UdpInputCapability,
    cursor_captured,
};

pub use gamepad::{
    GamepadCapability, GamepadState, MAX_PAD_NAME, MAX_PADS, PAD_A, PAD_B, PAD_BACK,
    PAD_BUTTONS_KNOWN, PAD_DPAD_DOWN, PAD_DPAD_LEFT, PAD_DPAD_RIGHT, PAD_DPAD_UP, PAD_GUIDE,
    PAD_LEFT_SHOULDER, PAD_LEFT_THUMB, PAD_PADDLE_1, PAD_PADDLE_2, PAD_PADDLE_3, PAD_PADDLE_4,
    PAD_RIGHT_SHOULDER, PAD_RIGHT_THUMB, PAD_SHARE, PAD_SLOT_REFUSED, PAD_START, PAD_X, PAD_Y,
    PadAssign, PadAssignReason, PadAttach, PadDetach, PadKind, RUMBLE_TTL_MS, Rumble,
    ViewerGamepadCapability,
};

pub use streams::{
    FIRST_EXTRA_STREAM, MAX_EXTRA_STREAMS, MultiDisplayCapability, StreamAck, StreamClose,
    StreamCloseReason, StreamOpen, StreamStatus,
};

pub use adv_key::{ADV_KEY_LEN, adv_key_packet, decode_adv_key};
pub use audio::{
    AUDIO_ENCODING_OPUS, AUDIO_ENCODING_PCM, AUDIO_HEADER_SIZE, AudioEncoding, AudioHeader,
    AudioMode, audio_packet, opus_audio_packet, opus_frames,
};
pub use capabilities::{
    AckUplinkFlags, CapabilityExtras, FilesCapability, HELLO_FLAG_CONTROLLER_ONLY,
    HELLO_FLAG_DELAY_GRADIENT, HELLO_FLAG_MATCH_REFRESH, HELLO_FLAG_PRECONNECT,
    HELLO_FLAG_ROLE_REVERSE, HELLO_FLAG_TAKEOVER, HELLO_FLAG_UDP, HELLO_SESSION_KEYS, HelloFlags,
    MouseButtons, SESSION_KEYS, UPLINK_DELAY_GRADIENT, UPLINK_NACK, VIDEO_FLAG_KEYFRAME,
    VideoFlags, WakeInterface, capabilities_packet, capabilities_packet_with_display_name,
    capabilities_packet_with_extras, capabilities_packet_with_files,
    capabilities_packet_with_files_and_wake, capabilities_packet_with_options,
};
pub use clipboard::{
    CLIPBOARD_FLAG_SYNC, CLIPBOARD_LIMIT, NOTICE_LIMIT, clipboard_packet,
    clipboard_packet_with_flags, notice_packet,
};
pub use clipboard_picture::{
    CLIPBOARD_ONLY_NEW_PICTURE, CLIPBOARD_PICTURE_LIMIT, CLIPBOARD_PICTURE_MAX_PIXELS,
    CLIPBOARD_PICTURE_MAX_SIDE, CLIPBOARD_TAKES_PICTURES, PictureFormat, PictureInfo,
    clipboard_picture_info, clipboard_picture_packet, picture_info,
};
pub use control::{
    AckStatus, CONTROL_ACTIVATE, CONTROL_AUDIO, CONTROL_CLIPBOARD_READ, CONTROL_CLIPBOARD_SYNC,
    CONTROL_FALLBACK_TCP, CONTROL_PAUSE, CONTROL_RECEIVE_FILES, CONTROL_REQUEST_CAPABILITIES,
    CONTROL_REQUEST_KEYFRAME, CONTROL_SELECT_DISPLAY, CONTROL_SET_BITRATE, CONTROL_SET_DISPLAY,
    CONTROL_SET_FPS, CONTROL_SET_MODE, CONTROL_SPEAKER_MUTE, CONTROL_THUMBNAIL, ControlCommand,
    ControlEvent, FeedbackEvent, NackEvent, control_packet, feedback_packet, nack_packet,
    nack_payload,
};
pub use display::{DisplayCapability, SetDisplay};
pub use drop::{
    DROP_EARLY_PREVIEW, DROP_GRID_LEN, DROP_MOTION_LEN, DROP_SHOWS_MOTION, DROP_SHOWS_PREVIEW,
    DROP_VERSION, DropHello, DropIntro, DropKind, DropMotion, DropNear, MAX_DROP_NAME,
    MAX_DROP_PREVIEW, decode_drop_preview, decode_drop_show, decode_drop_show_reply,
    drop_preview_packet, drop_show_packet, drop_show_reply_packet, max_drop_payload,
};
pub use files::{
    CancelReason, DEFAULT_CHUNK_BYTES, DEFAULT_MAX_FILE_BYTES, DEFAULT_MAX_FILES,
    DEFAULT_MAX_TRANSFER_BYTES, DEFAULT_WINDOW_BYTES, DoneStatus, FileData, FileDone, FileLimits,
    FileOffer, FileReceiver, FileReply, FileSink, MAX_NAME_BYTES, MIN_FREE_AFTER_TRANSFER,
    NameError, OfferedFile, OutPacket, ReplyStatus, SinkError,
};
pub use header::{
    Frame, HEADER_SIZE, MAGIC, MAX_OYN1_PAYLOAD, PacketHeader, PacketType, TYPE_ACK, TYPE_ADV_KEY,
    TYPE_APPROVAL, TYPE_APPROVAL_REQUEST, TYPE_AUDIO, TYPE_BATTERY, TYPE_CAPABILITIES,
    TYPE_CLIPBOARD, TYPE_CLIPBOARD_ANNOUNCE, TYPE_CLIPBOARD_GONE, TYPE_CLIPBOARD_PICTURE,
    TYPE_CLIPBOARD_PULL, TYPE_CLIPBOARD_READY, TYPE_CLIPBOARD_TEXT, TYPE_CONTROL,
    TYPE_DEVICE_ACTION, TYPE_DROP_HELLO, TYPE_DROP_MOTION, TYPE_DROP_NEAR, TYPE_DROP_PREVIEW,
    TYPE_DROP_SHOW, TYPE_DROP_SHOW_REPLY, TYPE_FEEDBACK, TYPE_FILE_CANCEL, TYPE_FILE_CREDIT,
    TYPE_FILE_DATA, TYPE_FILE_DONE, TYPE_FILE_OFFER, TYPE_FILE_REPLY, TYPE_GAMEPAD, TYPE_HELLO,
    TYPE_INPUT_SEQ, TYPE_KEY, TYPE_LISTEN, TYPE_MOUSE, TYPE_NACK, TYPE_NAME_UPDATE, TYPE_NOTICE,
    TYPE_PAD_ASSIGN, TYPE_PAD_ATTACH, TYPE_PAD_DETACH, TYPE_PEN, TYPE_PING, TYPE_PONG, TYPE_RESUME,
    TYPE_RESUME_TOKEN, TYPE_RUMBLE, TYPE_SHARED_ITEM, TYPE_TIER_UPGRADE_ACCEPT,
    TYPE_TIER_UPGRADE_REQUEST, TYPE_TIMING, TYPE_TOUCH, TYPE_TRUST, TYPE_VIDEO, decode_frame,
    decode_frame_exact, decode_header, encode_frame, encode_frame_raw, encode_frame_with_header,
    encode_into, packet,
};
pub use hello::{
    ACK_STATUS_BAD_REQUEST, ACK_STATUS_BUSY, ACK_STATUS_IN_USE, ACK_STATUS_UNSUPPORTED,
    HELLO_ACK_UPLINK_OFFSET, Hello, HelloAck, MAX_HELLO_NAME_LEN, SESSION_NONCE_LEN,
    codec_mask_from_hello, hello_ack, hello_ack_in_use, hello_ack_with_nonce, hello_device_name,
};
pub use input::{
    GamepadEvent, KeyEvent, MouseAction, MouseEvent, PEN_BUTTON_BARREL, PEN_BUTTON_ERASER,
    PenAction, PenEvent, TouchAction, TouchEvent, gamepad_packet, key_packet, key_payload,
    mouse_packet, mouse_payload, pen_packet, pen_payload, ping_packet, touch_packet, touch_payload,
};
pub use mode::{AUTO_OFF_AFTER_MS, GameCapability, ModePolicy, ModeSource, SessionMode, SetMode};

pub use resume::{
    RESUME_TOKEN_LEN, ResumeRequest, decode_resume_token, resume_packet, resume_token_packet,
};
pub use timing::{
    PONG_PAYLOAD, Pong, TIMING_MIN_PAYLOAD, TimingSample, pong_packet, timing_packet,
};
pub use vectors::{HexError, decode_hex, encode_hex};
pub use video::{VIDEO_HEADER_SIZE, VideoFrame, VideoHeader, video_packet};

/// Stable protocol error shared by framing and payload codecs.
///
/// The `code()` strings for framing errors are the same values used by
/// `tests/conformance/oyn1-vectors.json`, so a failing decoder can be compared
/// against the corpus directly.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProtocolError {
    /// First four bytes are not `OYN1`.
    #[error("invalid OYN1 magic")]
    BadMagic,
    /// Fewer bytes than the header, or fewer than the declared payload.
    #[error("truncated OYN1 frame: needed {needed} bytes, got {actual}")]
    Truncated { needed: usize, actual: usize },
    /// A strict packet-type parser saw an unassigned wire value.
    #[error("unknown OYN1 packet type {0}")]
    UnknownType(u8),
    /// A strict control-command parser saw an unassigned wire value.
    #[error("unknown OYN1 control command {0}")]
    UnknownControl(u8),
    /// Declared payload is above the 16 MiB maximum.
    #[error("OYN1 payload length {0} exceeds the {MAX_OYN1_PAYLOAD}-byte maximum")]
    LengthExceedsMax(usize),
    /// A header and its payload disagree, or an exact decoder saw trailing bytes.
    #[error("OYN1 payload length mismatch: expected {expected}, got {actual}")]
    PayloadLengthMismatch { expected: usize, actual: usize },
    /// A caller-provided encode buffer cannot hold the frame.
    #[error("OYN1 encode buffer too small: needed {needed} bytes, got {available}")]
    BufferTooSmall { needed: usize, available: usize },
    /// A payload is shorter than the minimum for its message type.
    #[error("{kind} payload is short: needed {needed} bytes, got {actual}")]
    PayloadTooShort {
        kind: &'static str,
        needed: usize,
        actual: usize,
    },
    /// A payload's contents are invalid for its message type.
    #[error("invalid {kind} payload")]
    InvalidPayload { kind: &'static str },
}

impl ProtocolError {
    /// Stable lower-case code used by the conformance corpus and the Swift and
    /// Kotlin ports.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::BadMagic => "bad_magic",
            Self::Truncated { .. } => "truncated",
            Self::UnknownType(_) => "unknown_type",
            Self::UnknownControl(_) => "unknown_control",
            Self::LengthExceedsMax(_) => "length_exceeds_max",
            Self::PayloadLengthMismatch { .. } => "payload_length_mismatch",
            Self::BufferTooSmall { .. } => "buffer_too_small",
            Self::PayloadTooShort { .. } => "payload_too_short",
            Self::InvalidPayload { .. } => "invalid_payload",
        }
    }
}
