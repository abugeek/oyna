//! The Oyna host engine: one implementation of the OYN1 host that every
//! desktop host runs.
//!
//! Everything in this crate is platform-neutral. Capture, encode, input,
//! audio, clipboard, advertising and prompting reach the operating system only
//! through the traits in [`backend`], one implementation per platform. The
//! bytes on the wire are owned by `oyna-protocol` and `oyna-transport`; this
//! crate only decides what to send and when, so extracting it from the Windows
//! host did not change the protocol.
//!
//! ```text
//! engine::run ─► admission   viewer slots, busy ack, consent, one-off timers
//!              ─► session     hello, codec choice, OYN1 loop, ABR, trust sync
//!                    └─► backend::{DisplaySource, InputSource, AudioSource, Clipboard}
//! ```
//!
//! The engine owns:
//!
//! - the accept loop and device handshakes through `oyna_device::HostAcceptor`
//!   (no loopback proxy: the TLS stream is served directly);
//! - admission: viewer slots, the busy acknowledgement, `--view-only`, the
//!   one-off 10 s control delay and its one-hour cap, headless approvals;
//! - the OYN1 session: capabilities, control, input, clipboard, ping/pong,
//!   NACK and receiver reports, ABR, and signed trust records;
//! - the OYN2 [`oyna_transport::ThreadedSender`] and its parameter-set /
//!   AV1 sequence-header repair.
//!
//! It owns no codec, no window handle and no OS call: those are backends.

pub mod admission;
pub mod audio_redundancy;
pub mod av1;
pub mod backend;
pub mod capabilities;
mod clipboard_pictures;
pub mod clipboard_sync;
pub mod control;
pub mod display_policy;
pub mod encoder_change;
pub mod engine;
pub mod files;
pub mod game_detect;
pub mod gamepad;
pub mod input_tag;
pub mod input_udp;
pub mod marks;
pub mod observer;
pub mod opus;
pub mod outgoing_files;
pub mod pad_keys;
mod parameter_sets;
pub mod permissions;
pub mod power;
pub mod prompter;
pub mod resume;
mod session;
pub mod still;
mod streams;
pub mod takeover;
pub mod thumbnail;

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]
mod tests;

pub use admission::{AdmissionPolicy, ONE_OFF_CONTROL_DELAY, ViewerAccess, ViewerSlot};
pub use backend::{
    AdvertiseInfo, Advertiser, AudioConfig, AudioHandle, AudioMuteControl, AudioOutput,
    AudioSource, Backends, CaptureConfig, CaptureHandle, CaptureTarget, Clipboard,
    ControllerDriver, CursorSource, CursorState, DEFAULT_AUDIO_BITRATE_BPS, DisplayInfo,
    DisplayLease, DisplaySelector, DisplaySource, DriverProbe, EncodedFrame, FileSinkSource,
    FrameSink, GamepadSink, GamepadSource, HostClock, InputSink, InputSource, MuteGuard,
    NoGamepadSink, NoGamepads, NoopAudioMute, PermissionSource, RumbleCallback, ViewerScreen,
    WakeSource,
};
pub use capabilities::Capabilities;
pub use control::{
    ControlLimits, EncoderTarget, fit_size, handle_control, rfb_buttons, scaled_dimension,
};
pub use display_policy::{DisplayPolicy, MAX_FPS};
pub use encoder_change::{EncoderChange, EncoderSettings, RebuildReason};
pub use engine::{
    EngineConfig, dial_and_serve, dial_and_serve_with_shutdown, run, run_with_shutdown,
};
pub use files::SessionFiles;
pub use gamepad::{
    PAD_KEEPALIVE_TIMEOUT, PadSlots, RUMBLE_REPEAT, SharedPads, SlotRumble, gamepads_from,
    next_viewer_id, no_gamepads,
};
pub use observer::{HostObserver, NoopObserver, SessionKind, ViewerLabel};
pub use outgoing_files::{SendFilesOutcome, SendRefusal};
pub use permissions::{HostAction, PERMISSIONS, PermissionRow, PermissionTable};
pub use power::{CountingPower, PowerAssertion, PowerHold, PowerScope, SessionPower};
pub use prompter::{
    FilePrompt, HostPrompter, OneOffDecision, PromptFuture, ViewerDecision, visitor_label,
};
pub use takeover::{SendFilesError, SessionCoordinator};
