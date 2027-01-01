//! The C ABI the WinUI 3 shell loads: discovery, this device's identity, and
//! viewer sessions.
//!
//! `windows-app/Oyna.WinUI` is C# and never speaks OYN1. Everything that
//! touches a socket, TLS, the trust store or mDNS lives here, in Rust, and is
//! re-used from the crates the rest of Oyna already runs:
//!
//! - [`oyna_bonjour_discovery`] for `_oyna._tcp` discovery;
//! - [`oyna_device`] for this device's identity and trust store;
//! - [`oyna_viewer`] for the whole session (handshake, OYN2, audio, metrics).
//!
//! The header the C# side compiles against is committed by hand at
//! `include/oyna_win_ffi.h`; `tests/header_layout.rs` pins the size and field
//! offsets of every `#[repr(C)]` type so a reorder cannot silently change the
//! ABI. There is no generated bindings step: the surface is small on purpose.
//!
//! # Threading
//!
//! - Discovery and session callbacks run on Rust threads. A caller that owns a
//!   UI must marshal to its own thread; the WinUI app enqueues to its
//!   `DispatcherQueue`.
//! - Every exported function is callable from any thread except that
//!   `oyna_discovery_stop` must not be called from inside the discovery
//!   callback (it joins the scanning thread), and `oyna_session_free` must not
//!   run while a callback for that session is still executing. The WinUI app
//!   frees a session only after it reports `CLOSED` or `FAILED`.
//!
//! # Safety
//!
//! This crate allows `unsafe` only in the pieces that must cross the C
//! boundary: pointer validation, the `extern "C"` callbacks, and the opaque
//! handle allocations. No `unsafe` reaches the viewer, device or discovery
//! crates.
//!
//! # Panics
//!
//! Exported functions validate before they touch memory and contain no
//! `unwrap`, indexing or arithmetic that can panic on caller input. The
//! workspace release profile is `panic = "abort"`, so an unexpected panic in
//! a release DLL ends the process instead of unwinding into C#.

#![allow(unsafe_code)] // The FFI boundary is the only unsafe code in this crate.

mod clipboard_pictures;
mod discovery;
mod drops;
pub use drops::{
    oyna_drop_claim, oyna_drop_command, oyna_drop_next, oyna_drop_release, oyna_drop_shared,
    oyna_output_preset,
};
mod drop;
mod drop_stage;
mod host;
#[cfg_attr(not(windows), allow(dead_code))]
mod host_history;
mod identity;
mod logging;
mod pairing;
mod presenter;
mod prompts;
mod session;
mod strings;
mod thumbnail;

use std::ffi::c_char;

pub use discovery::{
    OynaDiscovery, OynaHostCallback, OynaHostRecord, oyna_discovery_start, oyna_discovery_stop,
};
pub use drop::{
    OYNA_DROP_ACCEPTED, OYNA_DROP_CONNECTED, OYNA_DROP_END_DECLINED, OYNA_DROP_END_FAILED,
    OYNA_DROP_END_NO_ANSWER, OYNA_DROP_END_REFUSED, OYNA_DROP_END_SENDER_CANCELLED,
    OYNA_DROP_ENDED, OYNA_DROP_EVERYONE, OYNA_DROP_FAIL_BAD_FILES, OYNA_DROP_FAIL_BUSY,
    OYNA_DROP_FAIL_CANCELLED, OYNA_DROP_FAIL_DECLINED, OYNA_DROP_FAIL_NO_SPACE,
    OYNA_DROP_FAIL_NOT_ALLOWED, OYNA_DROP_FAIL_STOPPED, OYNA_DROP_FAIL_TOO_LARGE,
    OYNA_DROP_FAIL_UNREACHABLE, OYNA_DROP_FAILED, OYNA_DROP_GONE, OYNA_DROP_KNOWN, OYNA_DROP_MOVED,
    OYNA_DROP_NEAR, OYNA_DROP_OFF, OYNA_DROP_OFFER, OYNA_DROP_OPEN, OYNA_DROP_PREVIEW,
    OYNA_DROP_PROGRESS, OYNA_DROP_READY, OYNA_DROP_SAVED, OYNA_DROP_SENDING, OYNA_DROP_SENT,
    OYNA_DROP_SHOW, OYNA_DROP_STRANGER, OynaClipboardLocal, OynaClipboardWrite, OynaDrop,
    OynaDropCallback, OynaDropEvent, oyna_drop_answer, oyna_drop_cancel,
    oyna_drop_clipboard_copied, oyna_drop_clipboard_set_active, oyna_drop_clipboard_start,
    oyna_drop_free, oyna_drop_heard, oyna_drop_nearest, oyna_drop_ready_at, oyna_drop_refresh,
    oyna_drop_seek, oyna_drop_send_cancel, oyna_drop_send_files, oyna_drop_send_moved,
    oyna_drop_send_near, oyna_drop_send_preview, oyna_drop_send_show, oyna_drop_send_start,
    oyna_drop_set_receiving, oyna_drop_set_universal_clipboard, oyna_drop_start,
    oyna_drop_universal_clipboard,
};
pub use drop_stage::{
    OYNA_DROP_ACT_APART, OYNA_DROP_ACT_FAILED, OYNA_DROP_ACT_NEAR, OYNA_DROP_ACT_OFFERED,
    OYNA_DROP_ACT_RECEIVED, OYNA_DROP_ACT_SAVED, OYNA_DROP_ACT_SEND, OYNA_DROP_APART,
    OYNA_DROP_CUE_BACK, OYNA_DROP_CUE_LAND, OYNA_DROP_CUE_MEET, OYNA_DROP_CUE_SAVED,
    OYNA_DROP_CUE_SEND, OYNA_DROP_FLYING, OYNA_DROP_HELD, OYNA_DROP_LANDED, OYNA_DROP_RECEIVER,
    OYNA_DROP_SENDER, OYNA_DROP_TOGETHER, OYNA_DROP_TOUCH_CANCEL, OYNA_DROP_TOUCH_DOWN,
    OYNA_DROP_TOUCH_MOVE, OYNA_DROP_TOUCH_UP, OynaDropFrame, OynaDropStage, oyna_drop_stage_act,
    oyna_drop_stage_frame, oyna_drop_stage_free, oyna_drop_stage_moved, oyna_drop_stage_new,
    oyna_drop_stage_photo, oyna_drop_stage_resize, oyna_drop_stage_swap_chain,
    oyna_drop_stage_touch, oyna_drop_unit_mm,
};
pub use host::{
    OYNA_HOST_FAILED, OYNA_HOST_RUNNING, OYNA_HOST_STOPPED, OYNA_HOST_STOPPING,
    OYNA_SEND_DELIVERED, OYNA_SEND_NONE, OYNA_SEND_NOT_DELIVERED, OynaHost, OynaHostConfig,
    OynaHostHandle, OynaHostStatus, oyna_host_ack_files, oyna_host_allow_pairing,
    oyna_host_clear_history, oyna_host_close_pairing, oyna_host_controller_driver_detail,
    oyna_host_device_connected, oyna_host_error, oyna_host_free, oyna_host_is_paused,
    oyna_host_scan_offer_qr, oyna_host_send_files, oyna_host_send_result, oyna_host_set_paused,
    oyna_host_start, oyna_host_status, oyna_host_stop, oyna_host_trusted, oyna_host_viewer_name,
    oyna_virtual_display_available,
};
pub use identity::{
    OynaIdentity, oyna_identity_device_name, oyna_identity_free, oyna_identity_has_chosen_name,
    oyna_identity_my_devices_soft_cap, oyna_identity_open, oyna_identity_promote_to_mine,
    oyna_identity_revoke, oyna_identity_set_ask_each_time, oyna_identity_set_device_name,
    oyna_identity_set_nickname, oyna_identity_set_permissions, oyna_identity_trusted_count,
    oyna_identity_trusted_get, oyna_identity_trusted_meta, oyna_identity_wake,
};
pub use logging::oyna_win_ffi_init;
pub use pairing::{
    OynaPairing, OynaPairingRequestCallback, OynaPairingResultCallback, oyna_pairing_answer,
    oyna_pairing_free, oyna_pairing_start, oyna_pairing_was_downgraded,
};
pub use presenter::{
    OynaPresenter, OynaPresenterStats, oyna_presenter_bind_session, oyna_presenter_configure,
    oyna_presenter_create, oyna_presenter_create_composition, oyna_presenter_destroy,
    oyna_presenter_keysym, oyna_presenter_picture, oyna_presenter_push, oyna_presenter_reproject,
    oyna_presenter_reset, oyna_presenter_resize, oyna_presenter_set_frame,
    oyna_presenter_set_log_callback, oyna_presenter_set_relative, oyna_presenter_set_tearing,
    oyna_presenter_set_visible, oyna_presenter_stats, oyna_presenter_supported,
    oyna_presenter_swap_chain, oyna_presenter_tearing_active, oyna_presenter_tearing_decision,
};
pub use prompts::{
    OYNA_PROMPT_CONSENT, OYNA_PROMPT_CONTROL, OYNA_PROMPT_DENY, OYNA_PROMPT_FILES,
    OYNA_PROMPT_MINE, OYNA_PROMPT_NO, OYNA_PROMPT_ONCE, OYNA_PROMPT_PAIRING, OYNA_PROMPT_REMEMBER,
    OYNA_PROMPT_VIEW_ONLY, OYNA_PROMPT_YES, OynaHostPromptCallback, OynaHostPromptCancelCallback,
    oyna_host_answer_prompt, oyna_host_set_prompt_callbacks,
};
pub use session::{
    OynaAccessUnit, OynaAudioCallback, OynaAudioPacket, OynaClipboardCallback,
    OynaClipboardPictureCallback, OynaConnectRequest, OynaCursorCapturedCallback, OynaFileProgress,
    OynaInfoCallback, OynaMediaPathStats, OynaMetrics, OynaModeCallback, OynaNoticeCallback,
    OynaRumbleCallback, OynaSession, OynaSessionCallbacks, OynaStateCallback, OynaStreamInfo,
    OynaVideoCallback, oyna_auto_relative, oyna_enable_marks, oyna_session_activate,
    oyna_session_attach_pad, oyna_session_cancel_files, oyna_session_cancel_pre_connect,
    oyna_session_clear_mode_pin, oyna_session_connect, oyna_session_cursor_captured,
    oyna_session_detach_pad, oyna_session_disconnect, oyna_session_display_at,
    oyna_session_display_count, oyna_session_file_detail, oyna_session_file_progress,
    oyna_session_free, oyna_session_game_capability, oyna_session_is_paused,
    oyna_session_is_preconnected, oyna_session_listen, oyna_session_mark,
    oyna_session_media_path_stats, oyna_session_metrics, oyna_session_mode,
    oyna_session_pad_capability, oyna_session_pointer_sensitivity, oyna_session_pre_connect,
    oyna_session_request_clipboard, oyna_session_request_keyframe, oyna_session_select_display,
    oyna_session_send_clipboard, oyna_session_send_clipboard_picture, oyna_session_send_files,
    oyna_session_send_key, oyna_session_send_pen, oyna_session_send_pointer,
    oyna_session_send_relative, oyna_session_send_touch, oyna_session_set_audio,
    oyna_session_set_bitrate, oyna_session_set_mode, oyna_session_set_paused,
    oyna_session_set_pointer_sensitivity, oyna_session_state, oyna_session_trigger_tcp_fallback,
    oyna_session_update_pad, oyna_session_update_pad_raw, oyna_take_mark,
};
pub use thumbnail::{OYNA_THUMBNAIL_MAX_SIDE, nv12_to_bgra, oyna_thumbnail_fetch};

/// The header this DLL implements. The C# app refuses to use a DLL whose
/// version differs, so a stale copy beside the executable is caught at launch
/// instead of as a marshalling crash later.
///
/// Version 2 added input, clipboard/notice callbacks and the native presenter.
/// Version 3 added the file-drop calls and `OynaFileProgress`.
/// Version 4 added the in-process host (`oyna_host_*`) so one app can share
/// this PC as well as view another one.
/// Version 5 added file-received counts to `OynaHostStatus` and
/// `oyna_host_ack_files`, so the shell can tell the person a viewer sent
/// files to `%USERPROFILE%\Downloads\Oyna`.
/// Version 6 added touch, pen, pause, pre-connect activation, and cast-to controls (Phase 2 D1/D5/D8).
/// Version 7 added speculative pre-connect on card hover and standby pool cancellation (Phase 2 D8).
/// Version 8 added the shell's own prompts (`oyna_host_set_prompt_callbacks`,
/// `oyna_host_answer_prompt`), a real host-wide pause (`oyna_host_set_paused`), and `paused` and
/// `controlling` in `OynaHostStatus` for the sharing banner.
/// Version 9 added the game input surface (Phase 3 plans 02, 03 and 07): pad
/// attach/update/detach, relative motion, pointer sensitivity, the Desk/Game
/// mode, and the `on_rumble` and `on_mode` callbacks.
/// Version 10 added the controller driver probe and `pads_refused` in
/// `OynaHostStatus`.
/// Version 11 added `OynaHostConfig.match_screen` for matching the host display
/// to the viewer's screen.
/// Version 12 added the auto-relative surface (Phase 3 plan 07 M6): the
/// `on_cursor_captured` callback, `oyna_session_cursor_captured`, and
/// `oyna_auto_relative`, the shared pointer-lock rule.
/// Version 13 added trusted device enumeration and revocation
/// (`oyna_identity_trusted_count`, `oyna_identity_trusted_get`,
/// `oyna_identity_revoke`) and `OynaHostRecord.reserved[0]` paired flag.
/// Version 14 added device tiers (`Once` / `Saved` / `My Devices`), device
/// names (`oyna_identity_device_name`, `oyna_identity_set_device_name`,
/// `oyna_identity_has_chosen_name`), tier/device management (`trusted_meta`,
/// `promote_to_mine`, `set_ask_each_time`, `set_permissions`, `set_nickname`,
/// `my_devices_soft_cap`), `OYNA_PAIRING_PAIRED_MINE` / `OYNA_PAIR_ACCEPT_MINE`
/// / `OYNA_PROMPT_MINE` / `oyna_pairing_was_downgraded`, and removed
/// `oyna_host_cast_to`.
/// Version 15 added the display list (`oyna_session_display_count`,
/// `oyna_session_display_at`) for the session's display picker, and
/// `oyna_identity_wake` to wake a sleeping trusted device.
/// Version 16 added `oyna_host_viewer_name` (who is watching, by name, for
/// the banner) and `oyna_host_clear_history`; the host keeps a list of past
/// sessions in `sessions.json` beside the identity.
/// Version 18 added `oyna_host_send_files` and `oyna_host_send_result`:
/// files from this PC to the device connected now (a phone that said it can
/// receive), with `OYNA_SEND_*` for how the transfer ended.
/// Version 19 added `oyna_host_device_connected` (which trusted device is on
/// this PC now, for the device list) and the name a one-off visitor gives for
/// itself in the consent and remember prompts' `digits`, and
/// `oyna_thumbnail_fetch` (a live picture for the card of one of your own
/// devices, decoded with Windows' H.264 decoder).
/// Version 24 combines Drop, device actions, picture readback, clipboard pictures,
/// live marks and audio-only sessions.
/// Version 25 queues hover pre-connect without blocking the caller.
/// Version 26 adds first decode and present timestamps to the presenter stats.
/// Version 27 adds activated sessions to `OynaHostStatus`.
pub const OYNA_WIN_FFI_ABI_VERSION: u32 = 27;

/// No error.
pub const OYNA_OK: i32 = 0;
/// A pointer, length, enum value or string was not acceptable.
pub const OYNA_ERROR_INVALID_ARGUMENT: i32 = 1;
/// The operation needs Windows (the device identity's DPAPI key store).
pub const OYNA_ERROR_NOT_AVAILABLE: i32 = 2;
/// The session has no open connection to read metrics from.
pub const OYNA_ERROR_NOT_CONNECTED: i32 = 3;
/// A thread or runtime could not be created.
pub const OYNA_ERROR_INTERNAL: i32 = 4;

/// `oyna_session_connect` was called and the socket is opening.
pub const OYNA_STATE_CONNECTING: i32 = 1;
/// The handshake completed; frames can arrive.
pub const OYNA_STATE_STREAMING: i32 = 2;
/// The session ended cleanly.
pub const OYNA_STATE_CLOSED: i32 = 3;
/// The session ended with an error; `detail` says why.
pub const OYNA_STATE_FAILED: i32 = 4;
/// The link dropped and the viewer is retrying; `detail` carries the attempt
/// and delay. The shell should dim the last frame and say "Reconnecting…".
pub const OYNA_STATE_RESUMING: i32 = 5;

/// How the viewer authenticates the host (`OynaConnectRequest.auth`).
pub const OYNA_AUTH_PLAIN: i32 = 0;
/// Trusted-device TLS, falling back to the plain protocol on first use.
pub const OYNA_AUTH_DEVICE: i32 = 1;
/// Mutual TLS outside the trust store; the host may only allow watching.
pub const OYNA_AUTH_ONE_OFF: i32 = 2;
/// The long pairing code; with an identity the host is upgraded to a device.
pub const OYNA_AUTH_PINNED: i32 = 3;

/// Video over the OYN1 control connection (`OynaConnectRequest.transport`).
pub const OYNA_TRANSPORT_TCP: u8 = 0;
/// Video over OYN2/UDP, with FEC, NACK and receiver reports.
pub const OYNA_TRANSPORT_UDP: u8 = 1;

/// Pointer moved.
pub const OYNA_MOUSE_MOVE: u8 = 0;
/// A button was pressed; `buttons` is the new mask.
pub const OYNA_MOUSE_DOWN: u8 = 1;
/// A button was released; `buttons` is the new mask.
pub const OYNA_MOUSE_UP: u8 = 2;
/// Wheel event; `scroll_x`/`scroll_y` carry the deltas.
pub const OYNA_MOUSE_SCROLL: u8 = 3;
/// Pointer-locked relative motion; `x`/`y` are signed deltas.
pub const OYNA_MOUSE_RELATIVE: u8 = 4;

/// An Xbox-layout pad (`OynaPadKind`).
pub const OYNA_PAD_KIND_XBOX: u8 = 0;
/// A PlayStation-layout pad.
pub const OYNA_PAD_KIND_PLAYSTATION: u8 = 1;
/// A Switch-layout pad.
pub const OYNA_PAD_KIND_SWITCH: u8 = 2;
/// Anything else.
pub const OYNA_PAD_KIND_GENERIC: u8 = 3;
/// The on-screen gamepad (Phase 3 plan 06).
pub const OYNA_PAD_KIND_TOUCH: u8 = 4;

/// Ordinary desktop streaming (`OynaSessionMode`).
pub const OYNA_MODE_DESK: i32 = 0;
/// Game mode: latency-first settings, relative input, pads.
pub const OYNA_MODE_GAME: i32 = 1;

/// A person chose the mode; this pins it for the session.
pub const OYNA_MODE_SOURCE_MANUAL: i32 = 0;
/// The viewer's first pad attached, or its last one went away.
pub const OYNA_MODE_SOURCE_CONTROLLER: i32 = 1;
/// A full-screen game is in front on the host.
pub const OYNA_MODE_SOURCE_FULLSCREEN: i32 = 2;
/// The ten-second rule decided, or the person pressed "Auto".
pub const OYNA_MODE_SOURCE_AUTO: i32 = 3;

/// The host saved this device one-to-one.
pub const OYNA_PAIRING_PAIRED: i32 = 0;
/// Pairing failed; the result callback carries the reason.
pub const OYNA_PAIRING_FAILED: i32 = 1;
/// The comparison was rejected on one of the two screens.
pub const OYNA_PAIRING_DECLINED: i32 = 2;
/// Paired "Just this once": the host is trusted for this visit only and is
/// not stored. Connect now; do not add it to the device list.
pub const OYNA_PAIRING_PAIRED_ONCE: i32 = 3;
/// Paired into "My Devices": added to the person's own device group.
pub const OYNA_PAIRING_PAIRED_MINE: i32 = 4;

/// The person confirmed the codes match (save one-to-one).
pub const OYNA_PAIR_ACCEPT: i32 = 0;
/// The person rejected the comparison.
pub const OYNA_PAIR_REJECT: i32 = 1;
/// The other screen shows the code; this one typed it.
pub const OYNA_PAIR_ENTER_CODE: i32 = 2;
/// The person confirmed the codes match, for this visit only.
pub const OYNA_PAIR_ACCEPT_ONCE: i32 = 3;
/// The person confirmed the codes match and ticked "This is my own device".
pub const OYNA_PAIR_ACCEPT_MINE: i32 = 4;

/// H.264 (Annex-B).
pub const OYNA_CODEC_H264: u8 = 1;
/// HEVC (Annex-B).
pub const OYNA_CODEC_HEVC: u8 = 2;
/// AV1 (OBU).
pub const OYNA_CODEC_AV1: u8 = 3;
/// Offer every codec this build knows; the host picks the best.
pub const OYNA_CODEC_MASK_ALL: u8 = 0b111;

/// The header version this DLL implements.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_win_ffi_abi_version() -> u32 {
    OYNA_WIN_FFI_ABI_VERSION
}

/// The message for the last failure on this thread.
///
/// The pointer is owned by the DLL and stays valid until the next failing call
/// on the same thread. It is never null; an empty string means "no message".
#[unsafe(no_mangle)]
pub extern "C" fn oyna_last_error_message() -> *const c_char {
    strings::last_error_pointer()
}
