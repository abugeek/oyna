//! Per-connection approval prompt shown on the host machine.
//!
//! A viewer that passed pairing (or connected on a legacy LAN host) still has
//! to be approved by whoever sits at the host before any capture starts.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use std::net::SocketAddr;
use std::time::Duration;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDCANCEL, IDYES, MB_ICONQUESTION, MB_SETFOREGROUND, MB_SYSTEMMODAL, MB_TOPMOST,
    MB_YESNO, MB_YESNOCANCEL, MessageBoxW, PostMessageW, WM_CLOSE,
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
/// Asks whether to remember a one-off visitor after access was allowed.
pub fn ask_remember(peer: SocketAddr) -> bool {
    let title = wide("Remember this device?");
    let body = wide(&format!(
        "Remember {peer} as a trusted device?\n\n\
         Yes = the device can connect again without asking\n\
         No = this visit only\n\n\
         Nothing is stored unless you choose Yes."
    ));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_SYSTEMMODAL | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        let _ = tx.send(answer);
    });
    matches!(rx.recv_timeout(PROMPT_TIMEOUT), Ok(IDYES))
}

pub fn ask(peer: SocketAddr) -> Decision {
    let title = format!("OrchardPane connection request ({peer})");
    let title_wide = wide(&title);
    let body = wide(&format!(
        "{peer} wants to view this screen.\n\n\
         Yes = allow viewing and control (control starts after 10 seconds)\n\
         No = allow viewing only\n\
         Cancel = refuse"
    ));

    let (tx, rx) = std::sync::mpsc::channel();
    let dialog_title = title_wide.clone();
    std::thread::spawn(move || {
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

/// How long the person has to compare the two screens.
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);

/// Asks the person at this PC whether the code and emblem on this screen match
/// the one on the device that wants to pair. Blocks, so call it from
/// `spawn_blocking`. No answer in [`PAIRING_TIMEOUT`] counts as "no".
pub fn ask_pairing(peer_name: &str, digits: &str, shapes: &[u8; 4], colors: &[u8; 4]) -> bool {
    const SHAPE_NAMES: [&str; 8] = [
        "circle", "square", "triangle", "diamond", "pentagon", "hexagon", "star", "plus",
    ];
    const COLOR_NAMES: [&str; 8] = [
        "orange", "yellow", "green", "cyan", "blue", "violet", "pink", "red",
    ];
    let title_wide = wide("Pair a new device");
    let grouped = if digits.len() == 6 {
        format!("{} {}", &digits[..3], &digits[3..])
    } else {
        digits.to_owned()
    };
    let emblem = (0..4)
        .map(|index| {
            format!(
                "{} {}",
                SHAPE_NAMES[usize::from(shapes[index]) & 7],
                COLOR_NAMES[usize::from(colors[index]) & 7]
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let body = wide(&format!(
        "\"{peer_name}\" wants to pair with this PC.\n\n\
         The code on both screens must be:\n\n    {grouped}\n\n\
         The emblem must be:\n\n    {emblem}\n\n\
         Choose Yes only if both match."
    ));

    let (tx, rx) = std::sync::mpsc::channel();
    let dialog_title = title_wide.clone();
    std::thread::spawn(move || {
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                dialog_title.as_ptr(),
                MB_YESNO | MB_ICONQUESTION | MB_SYSTEMMODAL | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        if tx.send(answer).is_err() {
            tracing::debug!("pairing answer arrived after the prompt timed out");
        }
    });

    if let Ok(answer) = rx.recv_timeout(PAIRING_TIMEOUT) {
        answer == IDYES
    } else {
        tracing::warn!("pairing prompt timed out; declining");
        unsafe {
            let window = FindWindowW(std::ptr::null(), title_wide.as_ptr());
            if !window.is_null() {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        false
    }
}
