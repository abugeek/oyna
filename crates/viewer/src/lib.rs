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
//! # Boundaries
//!
//! - No automatic reconnect. Plan 18 (TLS resumption and a resume token) owns
//!   that; today the shell hears [`CloseReason`] from `on_closed` and calls
//!   [`ViewerRuntime::connect`] again. Nothing in the runtime is per-session
//!   state, so a second connect is safe.
//! - No pairing UI and no approval signing. A one-off approval request from a
//!   headless host is logged and left unanswered; approving it needs the device
//!   identity and a person, which is the pairing surface's job (plan 03 M6).
//! - No key mapping. Keysyms are the host's vocabulary and the shell maps its
//!   native key events, exactly as the Tauri webview does.
//! - No decoder or presenter. [`AccessUnit`] and [`AudioPacket`] are borrowed
//!   for the duration of the callback; copy what must outlive it.

mod audio;
mod connect;
mod error;
mod files;
mod input;
mod metrics;
mod quality;
mod session;
mod sink;
mod tcp_reader;
mod udp_reader;
pub mod wake;

pub use connect::{Auth, CodecRequest, ConnectRequest, ViewerRuntime};
pub use error::{Rejection, ViewerError};
pub use files::{
    FilePacing, FileProgress, FileRefusal, FileSendOptions, FileSent, FileTransfer,
    FileTransferError, FileTransferListener, FileTransferSnapshot, HostCancelReason,
    LocalPathError, TransferOutcome, TransferState,
};
pub use input::PointerEvent;
pub use metrics::StreamMetricsSnapshot;
pub use quality::QualityController;
pub use session::SessionHandle;
pub use sink::{
    AccessUnit, AudioPacket, CloseReason, HostDisplay, HostFeatures, HostFiles, HostWake,
    HostWakeInterface, InputSpace, MediaTransport, SessionSink, StreamInfo,
};

// Re-exported so a shell can talk about protocol values without a second
// dependency for two enums.
pub use oyna_protocol::{AudioEncoding, MouseAction as PointerAction};
