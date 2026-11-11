//! Null-handle and bad-value guards for the game input calls (Phase 3 plan 03
//! M5).
//!
//! The behaviour behind them is exercised end to end in `oyna-viewer`; here we
//! pin the contract the C# wrapper relies on when it is called at the wrong
//! time (no session, an unknown enum value, a null output).

// The crate permits `unsafe` only at the FFI boundary; calling that boundary is
// exactly what this test file does.
#![allow(unsafe_code)]

use std::ptr;

use oyna_win_ffi::{
    OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_CONNECTED, OYNA_MODE_DESK, OYNA_MODE_GAME,
    OYNA_MODE_SOURCE_AUTO, OYNA_MODE_SOURCE_CONTROLLER, OYNA_MODE_SOURCE_FULLSCREEN,
    OYNA_MODE_SOURCE_MANUAL, OYNA_PAD_KIND_GENERIC, OYNA_PAD_KIND_PLAYSTATION,
    OYNA_PAD_KIND_SWITCH, OYNA_PAD_KIND_TOUCH, OYNA_PAD_KIND_XBOX, oyna_auto_relative,
    oyna_session_attach_pad, oyna_session_clear_mode_pin, oyna_session_cursor_captured,
    oyna_session_detach_pad, oyna_session_game_capability, oyna_session_mode,
    oyna_session_pad_capability, oyna_session_pointer_sensitivity, oyna_session_send_relative,
    oyna_session_set_mode, oyna_session_set_pointer_sensitivity, oyna_session_update_pad,
};

#[test]
fn the_pad_calls_reject_a_null_session() {
    let mut max_pads = 0u8;
    // SAFETY: a null session is explicitly allowed and takes the error path.
    let capability = unsafe { oyna_session_pad_capability(ptr::null(), &raw mut max_pads) };
    assert_eq!(capability, OYNA_ERROR_INVALID_ARGUMENT);
    assert_eq!(max_pads, 0, "nothing was written");

    // SAFETY: a null session and a null name are allowed.
    let attached =
        unsafe { oyna_session_attach_pad(ptr::null_mut(), 0, OYNA_PAD_KIND_XBOX, ptr::null()) };
    assert_eq!(attached, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session is allowed.
    let updated = unsafe { oyna_session_update_pad(ptr::null_mut(), 0, 0, 0, 0, 0, 0, 0, 0) };
    assert_eq!(updated, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session is allowed.
    let detached = unsafe { oyna_session_detach_pad(ptr::null_mut(), 0) };
    assert_eq!(detached, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn a_null_output_pointer_is_rejected_without_writing() {
    // SAFETY: a null session and a null output, both allowed and checked.
    let capability = unsafe { oyna_session_pad_capability(ptr::null(), ptr::null_mut()) };
    assert_eq!(capability, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session and a null output, both allowed and checked.
    let sensitivity = unsafe { oyna_session_pointer_sensitivity(ptr::null(), ptr::null_mut()) };
    assert_eq!(sensitivity, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session and null outputs, all allowed and checked.
    let mode = unsafe { oyna_session_mode(ptr::null(), ptr::null_mut(), ptr::null_mut()) };
    assert_eq!(mode, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn the_relative_and_sensitivity_calls_reject_a_null_session() {
    // SAFETY: a null session is allowed.
    let relative = unsafe { oyna_session_send_relative(ptr::null_mut(), 1, 2, 0) };
    assert_eq!(relative, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session is allowed.
    let set = unsafe { oyna_session_set_pointer_sensitivity(ptr::null_mut(), 2.0) };
    assert_eq!(set, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn the_mode_calls_reject_a_null_session() {
    // SAFETY: a null session is allowed.
    let offered = unsafe { oyna_session_game_capability(ptr::null()) };
    assert_eq!(offered, 0, "no session means no capability");

    // SAFETY: a null session is allowed.
    let set = unsafe { oyna_session_set_mode(ptr::null_mut(), OYNA_MODE_GAME) };
    assert_eq!(set, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session is allowed.
    let cleared = unsafe { oyna_session_clear_mode_pin(ptr::null_mut()) };
    assert_eq!(cleared, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn an_unknown_mode_or_pad_kind_is_refused() {
    // The value check runs before the session check, so a bad enum is reported
    // as a bad argument even with no session: the C# wrapper's own validation
    // and this one agree.
    // SAFETY: a null session is allowed; the mode value is the point.
    let set = unsafe { oyna_session_set_mode(ptr::null_mut(), 99) };
    assert_eq!(set, OYNA_ERROR_INVALID_ARGUMENT);

    // SAFETY: a null session and a null name are allowed; the kind is the point.
    let attached = unsafe { oyna_session_attach_pad(ptr::null_mut(), 0, 99, ptr::null()) };
    assert_eq!(attached, OYNA_ERROR_INVALID_ARGUMENT);
}

#[test]
fn a_null_session_has_no_cursor_state() {
    // The shell asks once after STREAMING; -1 is also what a session that has
    // not finished connecting answers, and it means "decide nothing yet".
    // SAFETY: a null session is allowed.
    let captured = unsafe { oyna_session_cursor_captured(ptr::null()) };
    assert_eq!(captured, -1);
}

#[test]
fn the_auto_relative_rule_is_the_shared_one() {
    // Auto (manual -1): a captured cursor locks only in game mode.
    assert_eq!(oyna_auto_relative(1, OYNA_MODE_GAME, -1), 1);
    assert_eq!(oyna_auto_relative(1, OYNA_MODE_DESK, -1), 0);
    assert_eq!(oyna_auto_relative(0, OYNA_MODE_GAME, -1), 0);
    // A manual choice always wins, in either direction.
    assert_eq!(oyna_auto_relative(0, OYNA_MODE_DESK, 1), 1);
    assert_eq!(oyna_auto_relative(1, OYNA_MODE_GAME, 0), 0);
    // Any non-zero "captured" is captured; an unknown mode is desk.
    assert_eq!(oyna_auto_relative(7, OYNA_MODE_GAME, -1), 1);
    assert_eq!(oyna_auto_relative(1, 99, -1), 0);
    assert_eq!(oyna_auto_relative(1, 99, 1), 1);
    // Anything that is not 0 or 1 means "the person has not chosen".
    assert_eq!(oyna_auto_relative(1, OYNA_MODE_GAME, -7), 1);
}

#[test]
fn the_wire_values_are_the_ones_the_header_documents() {
    // A shell switches on these, so they are part of the ABI, not an
    // implementation detail.
    assert_eq!(OYNA_PAD_KIND_XBOX, 0);
    assert_eq!(OYNA_PAD_KIND_PLAYSTATION, 1);
    assert_eq!(OYNA_PAD_KIND_SWITCH, 2);
    assert_eq!(OYNA_PAD_KIND_GENERIC, 3);
    assert_eq!(OYNA_PAD_KIND_TOUCH, 4);
    assert_eq!(OYNA_MODE_DESK, 0);
    assert_eq!(OYNA_MODE_GAME, 1);
    assert_eq!(OYNA_MODE_SOURCE_MANUAL, 0);
    assert_eq!(OYNA_MODE_SOURCE_CONTROLLER, 1);
    assert_eq!(OYNA_MODE_SOURCE_FULLSCREEN, 2);
    assert_eq!(OYNA_MODE_SOURCE_AUTO, 3);
    // And the pad kinds match the protocol's own wire ids, so a shell can pass
    // a value it read from a capability document straight through.
    assert_eq!(
        OYNA_PAD_KIND_XBOX,
        oyna_protocol::gamepad::PadKind::Xbox.wire_id()
    );
    assert_eq!(
        OYNA_PAD_KIND_TOUCH,
        oyna_protocol::gamepad::PadKind::Touch.wire_id()
    );
    let _ = OYNA_ERROR_NOT_CONNECTED;
}
