//! The platform-neutral Oyna viewer engine.
//!
//! `oyna-host-engine` is the host half of one OYN1 session; this crate is the
//! viewer half. It owns the socket, the handshake, the OYN1 read loop, OYN2
//! reassembly, NACK and receiver reports, audio negotiation and the link
//! metrics, and it hands a shell encoded access units. It owns no window, no
//! decoder, no audio device and no D3D: a Tauri webview, a WinUI
//! `SwapChainPanel` and a test all drive the same [`SessionHandle`].
//!
//! ```text
//! ViewerRuntime::connect(request, sink) ─► SessionHandle
//!                                            │ send_pointer / send_key / set_audio …
//!                                            ▼
//!                              SessionSink::on_video / on_audio / on_info / on_closed
//! ```
//!
//! # Compatibility
//!
//! The bytes are the Tauri viewer's bytes: `oyna_protocol` owns the framing and
//! the messages, `oyna_transport` owns OYN2, and no wire behaviour is added or
//! removed here. A Mac host (`oyna-host`), the Windows host and the Swift host
//! serve this viewer unchanged.
//!
//! # Verification without a display
//!
//! The crate's tests drive the real `oyna_host_engine` session over loopback
//! with fake capture, input and audio backends, so they run on a locked screen
//! or in CI. They cover a plain TCP session with video, the device-TLS path
//! with two temporary identities, a pinned code, OYN2 video over UDP, audio
//! negotiation, and reconnecting after the link drops. What they cannot cover
//! is the platform's own decoder, presenter and audio device.
//!
//! `cargo run -p oyna-viewer --example probe -- --address HOST:PORT` is the
//! same session loop against a host on the network, printing what arrives; it
//! is the check to run against `oyna-host --mock-stream` or a real Mac.
//!
//! # Network blips
//!
//! A session resumes by itself (plan 18 part A). The viewer treats 500 ms
//! without a single packet — video, audio, heartbeat or pong — as a drop, and a
//! transport error ends the link at once. A [`SessionHandle`] then reconnects
//! with the caller's [`ConnectRequest`] and sink, waiting 250 ms → 500 ms → 1 s
//! → 2 s and every 2 s after that, for up to 30 s, reporting
//! [`ResumeProgress::Resuming`] and [`ResumeProgress::Resumed`] through
//! [`SessionSink::on_resume`]. `on_closed` fires only when the session really
//! ends: the budget is spent, a refusal no retry can change arrives, or the
//! shell closes the handle.
//!
//! A shell keeps its last frame across the gap and replaces it on the first
//! keyframe of the new link; the viewer asks the host for an IDR as soon as the
//! resumed handshake completes, so that is the first frame.
//!
//! # Boundaries
//!
//! - No resume *token*: plan 18's OYN1 types 34/35 and the host's retained
//!   session state are not implemented here, so a resume opens a new session
//!   (the host starts its stream again). TLS 1.3 session resumption is
//!   implemented in `oyna-core`/`oyna-device`, so the handshake is short.
//! - No pairing UI and no approval signing. A one-off approval request from a
//!   headless host is logged and left unanswered; approving it needs the device
//!   identity and a person, which is the pairing surface's job (plan 03 M6).
//! - No key mapping. Keysyms are the host's vocabulary and the shell maps its
//!   native key events, exactly as the Tauri webview does.
//! - No decoder or presenter. [`AccessUnit`] and [`AudioPacket`] are borrowed
//!   for the duration of the callback; copy what must outlive it.

mod audio;
pub mod audio_target;
mod clipboard_pictures;
mod connect;
pub mod decode_budget;
mod error;
mod files;
mod gamepad;
mod input;
mod input_udp;
pub mod latency;
pub mod link_health;
mod metrics;
pub mod power;
mod quality;
pub mod resume;
mod session;
mod sink;
mod tcp_reader;
pub mod thumbnail;
pub mod touch_pad;
mod udp_reader;
pub mod wake;

pub use audio_target::{AudioTarget, JitterWindow};
pub use clipboard_pictures::{PictureDesk, SharedPictures};
pub use connect::{Auth, CodecRequest, ConnectRequest, ViewerRuntime};
pub use decode_budget::{DecodeBudget, DecodeCodec, DecodeMeasurement};
pub use error::{Rejection, ViewerError};
pub use files::{
    FilePacing, FileProgress, FileRefusal, FileSendOptions, FileSent, FileTransfer,
    FileTransferError, FileTransferListener, FileTransferSnapshot, HostCancelReason,
    LocalPathError, TransferOutcome, TransferState,
};
pub use gamepad::{
    GYRO_FULL_SCALE_DPS, GyroConfig, GyroOutput, GyroSample, MAX_VIEWER_PADS, PAD_COALESCE,
    PAD_KEEPALIVE, PadMapper, PadScheduler, RawPad, RumbleIn, STICK_DEADZONE, TRIGGER_THRESHOLD,
    truncate_pad_name,
};
pub use input::{
    InputMode, InputStats, MAX_POINTER_SENSITIVITY, MIN_POINTER_SENSITIVITY, PointerEvent,
    auto_relative, clamp_pointer_sensitivity,
};
pub use link_health::{LinkGrade, LinkHealth, LinkSample};
pub use metrics::{MediaPathStats, StreamMetricsSnapshot};
pub use power::{is_mains_powered, is_on_battery, set_test_battery_override};
pub use quality::QualityController;
pub use resume::ResumePolicy;
pub use session::SessionHandle;
pub use sink::{
    AccessUnit, AudioPacket, CloseReason, HostDisplay, HostFeatureVersion, HostFeatures, HostFiles,
    HostGame, HostGamepad, HostUdpInput, HostWake, HostWakeInterface, InputSpace, MediaTransport,
    ResumeProgress, SessionSink, StreamInfo,
};
pub use thumbnail::{Thumbnail, thumbnail_request};

// Re-exported so a shell can talk about protocol values without a second
// dependency for two enums.
pub use oyna_protocol::gamepad::{GamepadState, PadKind};
pub use oyna_protocol::{AudioEncoding, ModeSource, MouseAction as PointerAction, SessionMode};
