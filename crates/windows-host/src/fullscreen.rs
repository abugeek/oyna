//! Whether a full-screen game is in front (Phase 3 plan 02 M5, decision P5).
//!
//! Windows answers this directly: `SHQueryUserNotificationState` reports
//! `QUNS_RUNNING_D3D_FULL_SCREEN` while a game holds the screen, which is the
//! same signal that suppresses notifications. It is one call with no pointers
//! and no COM, so it is cheap enough to ask once a second.
//!
//! `QUNS_BUSY` is deliberately not a candidate. It is what a full-screen video
//! call, a slideshow and a game that took exclusive full screen all report, so
//! treating it as a game would turn the session into game mode during a meeting.
//! The plan's second half — `QUNS_BUSY` plus a foreground window that covers the
//! captured output — needs the foreground window's rect and the monitor it is
//! on; that is a separate change with its own rig check.

// One Win32 call, with the safety argument written at the call site.
#![allow(unsafe_code)]

use oyna_host_engine::game_detect::FullscreenSource;

/// The Windows answer to "is a full-screen game in front?".
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsFullscreen;

impl FullscreenSource for WindowsFullscreen {
    fn fullscreen(&self) -> bool {
        query()
    }
}

/// One `SHQueryUserNotificationState` call.
///
/// A failure is "no": a host that cannot tell must not claim a game is running,
/// because that would switch the encoder on a guess.
fn query() -> bool {
    use windows_sys::Win32::UI::Shell::{
        QUERY_USER_NOTIFICATION_STATE, QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    // SAFETY: the call takes one out-pointer to a value this frame owns and
    // writes nothing else; the state is read only after a success code.
    let result = unsafe { SHQueryUserNotificationState(&raw mut state) };
    result >= 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN
}
