//! Per-connection approval prompt shown on the host machine.
//!
//! A viewer that passed pairing (or connected on a legacy LAN host) still has
//! to be approved by whoever sits at the host before any capture starts.

#![expect(
    unsafe_code,
    reason = "this module implements the platform FFI boundary"
)]

use std::net::SocketAddr;
use std::time::Duration;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDCANCEL, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST,
    MB_YESNOCANCEL, MessageBoxW, PostMessageW, WM_CLOSE,
};

/// How long the host user has to answer before the viewer is refused.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Viewer may watch and control.
    Control,
    /// Viewer may watch only.
    ViewOnly,
    Deny,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Asks the person at the host machine. Blocks, so call it from
/// `spawn_blocking`. A prompt that is not answered within [`PROMPT_TIMEOUT`]
/// is closed and counts as a refusal.
pub fn ask(peer: SocketAddr) -> Decision {
    let title = format!("OrchardPane connection request ({peer})");
    let title_wide = wide(&title);
    let body = wide(&format!(
        "{peer} wants to view this screen.\n\n\
         Yes = allow viewing and control\n\
         No = allow viewing only\n\
         Cancel = refuse"
    ));

    let (tx, rx) = std::sync::mpsc::channel();
    let dialog_title = title_wide.clone();
    std::thread::spawn(move || {
        // SAFETY: both wide strings are owned by this closure and live until
        // MessageBoxW returns; a null owner creates a top-level dialog.
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                dialog_title.as_ptr(),
                MB_YESNOCANCEL | MB_ICONQUESTION | MB_SYSTEMMODAL | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        if tx.send(answer).is_err() {
            tracing::debug!("consent answer arrived after the prompt timed out");
        }
    });

    match rx.recv_timeout(PROMPT_TIMEOUT) {
        Ok(IDYES) => Decision::Control,
        Ok(IDCANCEL) => Decision::Deny,
        Ok(_) => Decision::ViewOnly,
        Err(_) => {
            tracing::warn!(%peer, "consent prompt timed out; refusing viewer");
            // SAFETY: `title_wide` is a NUL-terminated string owned for the
            // duration of this block; a null class name searches by title.
            unsafe {
                let window = FindWindowW(std::ptr::null(), title_wide.as_ptr());
                if !window.is_null() {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
            }
            Decision::Deny
        }
    }
}
