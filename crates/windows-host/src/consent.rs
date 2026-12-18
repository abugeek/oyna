//! Per-connection approval prompt shown on the host machine.
//!
//! A viewer that passed pairing (or connected on a legacy LAN host) still has
//! to be approved by whoever sits at the host before any capture starts.

#![allow(unsafe_code, clippy::undocumented_unsafe_blocks)]

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::time::Duration;

use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IDCANCEL, IDYES, MB_ICONQUESTION, MB_ICONWARNING, MB_SETFOREGROUND,
    MB_SYSTEMMODAL, MB_TOPMOST, MB_YESNO, MB_YESNOCANCEL, MessageBoxW, PostMessageW, WM_CLOSE,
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

/// A prompt the shell shows in its own window instead of a message box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellPrompt {
    /// Someone asks to see this PC (F5). `peer` is the network address, for
    /// logs and technical details only. `name` is what a one-off visitor
    /// calls itself in its hello: its own claim, shown as such.
    Consent {
        peer: SocketAddr,
        name: Option<String>,
    },
    /// Another device wants to add this PC (F2, the host's half).
    Pairing {
        peer_name: String,
        digits: String,
        shapes: [u8; 4],
        colors: [u8; 4],
    },
    /// After a one-off visitor was let in: may it connect again without asking?
    /// `name` as in [`ShellPrompt::Consent`].
    Remember {
        peer: SocketAddr,
        name: Option<String>,
    },
    /// A one-off visitor wants to send files. `files` is one line per file,
    /// risky types marked, already capped for display.
    Files { peer: SocketAddr, files: String },
}

/// Shell answer to [`ShellPrompt::Consent`]: refuse.
pub const ANSWER_DENY: i32 = 0;
/// Shell answer to [`ShellPrompt::Consent`]: watch only.
pub const ANSWER_VIEW_ONLY: i32 = 1;
/// Shell answer to [`ShellPrompt::Consent`]: watch, and control after the delay.
pub const ANSWER_CONTROL: i32 = 2;
/// Shell answer to [`ShellPrompt::Pairing`]: the codes differ.
pub const ANSWER_NO: i32 = 0;
/// Shell answer to [`ShellPrompt::Pairing`]: the codes match; save the device
/// one-to-one.
pub const ANSWER_YES: i32 = 1;
/// Shell answer to [`ShellPrompt::Pairing`]: the codes match, but for this
/// visit only. Nothing is stored and no unlock is asked.
pub const ANSWER_ONCE: i32 = 2;
/// Shell answer to [`ShellPrompt::Pairing`]: the codes match; add to My Devices.
pub const ANSWER_MINE: i32 = 3;
// [`ShellPrompt::Remember`] and [`ShellPrompt::Files`] take [`ANSWER_YES`]
// for yes; anything else is no.

/// What the person at this PC said about a pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingReply {
    /// The codes differ, or nobody answered.
    Reject,
    /// The codes match: save the device one-to-one.
    Saved,
    /// The codes match: add the device to My Devices.
    Mine,
    /// The codes match: let it in "Just this once".
    Once,
}

/// A shell that shows prompts itself (the WinUI app). Answers come back
/// through [`answer`]; the waiting and the timeouts stay here.
pub trait PromptShell: Send + Sync {
    /// Shows the prompt. `false` means it could not, and the message box is
    /// used instead.
    fn show(&self, id: u32, prompt: &ShellPrompt) -> bool;

    /// The prompt timed out: close it. A late answer is ignored.
    fn cancel(&self, id: u32);
}

static SHELL: RwLock<Option<Arc<dyn PromptShell>>> = RwLock::new(None);
static PENDING: Mutex<Vec<(u32, mpsc::Sender<i32>)>> = Mutex::new(Vec::new());
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Routes prompts to `shell`, or back to message boxes with `None`.
pub fn set_shell(shell: Option<Arc<dyn PromptShell>>) {
    match SHELL.write() {
        Ok(mut slot) => *slot = shell,
        Err(error) => tracing::error!(%error, "prompt shell slot is poisoned"),
    }
}

/// Delivers the shell's answer to prompt `id`. `false` when nobody is waiting
/// (it timed out, or was already answered).
pub fn answer(id: u32, value: i32) -> bool {
    let sender = take_pending(id);
    sender.is_some_and(|sender| sender.send(value).is_ok())
}

fn take_pending(id: u32) -> Option<mpsc::Sender<i32>> {
    let mut pending = match PENDING.lock() {
        Ok(pending) => pending,
        Err(error) => {
            tracing::error!(%error, "pending prompts are poisoned");
            return None;
        }
    };
    let index = pending
        .iter()
        .position(|(pending_id, _)| *pending_id == id)?;
    Some(pending.swap_remove(index).1)
}

/// What asking the shell came to.
enum ShellOutcome {
    /// No shell, or it could not show the prompt: use the message box.
    NoShell,
    /// Nobody answered in time; the prompt was cancelled.
    TimedOut,
    Answered(i32),
}

/// Asks the shell, if one is registered, and waits up to `timeout`.
fn ask_shell(prompt: &ShellPrompt, timeout: Duration) -> ShellOutcome {
    let shell = match SHELL.read() {
        Ok(slot) => slot.clone(),
        Err(error) => {
            tracing::error!(%error, "prompt shell slot is poisoned; using a message box");
            None
        }
    };
    let Some(shell) = shell else {
        return ShellOutcome::NoShell;
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    match PENDING.lock() {
        Ok(mut pending) => pending.push((id, tx)),
        Err(error) => {
            tracing::error!(%error, "pending prompts are poisoned; using a message box");
            return ShellOutcome::NoShell;
        }
    }
    if !shell.show(id, prompt) {
        drop(take_pending(id));
        tracing::warn!("the shell could not show a prompt; using a message box");
        return ShellOutcome::NoShell;
    }
    if let Ok(value) = rx.recv_timeout(timeout) {
        ShellOutcome::Answered(value)
    } else {
        drop(take_pending(id));
        shell.cancel(id);
        ShellOutcome::TimedOut
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Asks the person at the host machine. Blocks, so call it from
/// `spawn_blocking`. A prompt that is not answered within [`PROMPT_TIMEOUT`]
/// is closed and counts as a refusal.
/// Asks whether to remember a one-off visitor after access was allowed.
pub fn ask_remember(peer: SocketAddr) -> bool {
    ask_remember_named(peer, None)
}

/// [`ask_remember`] with the name the visitor gave, if any.
pub fn ask_remember_named(peer: SocketAddr, name: Option<&str>) -> bool {
    let prompt = ShellPrompt::Remember {
        peer,
        name: name.map(str::to_owned),
    };
    match ask_shell(&prompt, PROMPT_TIMEOUT) {
        ShellOutcome::Answered(value) => return value == ANSWER_YES,
        ShellOutcome::TimedOut => return false,
        ShellOutcome::NoShell => {}
    }
    let label = oyna_host_engine::visitor_label(peer, name);
    let title = wide("Remember this device?");
    let body = wide(&format!(
        "Remember {label} as a trusted device?\n\n\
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
    ask_named(peer, None)
}

/// [`ask`] for a one-off visitor that gave its name. The name is its own
/// claim, so the message box quotes it beside the address.
pub fn ask_named(peer: SocketAddr, name: Option<&str>) -> Decision {
    let prompt = ShellPrompt::Consent {
        peer,
        name: name.map(str::to_owned),
    };
    match ask_shell(&prompt, PROMPT_TIMEOUT) {
        ShellOutcome::Answered(ANSWER_CONTROL) => return Decision::Control,
        ShellOutcome::Answered(ANSWER_VIEW_ONLY) => return Decision::ViewOnly,
        ShellOutcome::Answered(_) => return Decision::Deny,
        ShellOutcome::TimedOut => {
            tracing::warn!(%peer, "consent sheet timed out; refusing viewer");
            return Decision::Deny;
        }
        ShellOutcome::NoShell => {}
    }
    let label = oyna_host_engine::visitor_label(peer, name);
    let title = format!("Oyna connection request ({label})");
    let title_wide = wide(&title);
    let body = wide(&format!(
        "{label} wants to view this screen.\n\n\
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

/// One line per file (name and size), a marked line under a risky one, at
/// most 16 files and then a count of the rest.
fn file_lines(files: &[oyna_host_engine::FilePrompt]) -> String {
    let mut text = String::new();
    for file in files.iter().take(16) {
        let _ = writeln!(text, "{} ({} bytes)", file.name, file.size);
        if let Some(warning) = file.warning() {
            let _ = writeln!(text, "  !! {warning}");
        }
    }
    if files.len() > 16 {
        let _ = writeln!(text, "... and {} more", files.len() - 16);
    }
    text
}

/// Asks whether a one-off visitor may send these files, listing every name and
/// marking risky types. Blocks, so call it from `spawn_blocking`; a timeout is
/// a refusal.
pub fn ask_files(peer: SocketAddr, files: &[oyna_host_engine::FilePrompt]) -> bool {
    let list = file_lines(files);
    match ask_shell(
        &ShellPrompt::Files {
            peer,
            files: list.clone(),
        },
        PROMPT_TIMEOUT,
    ) {
        ShellOutcome::Answered(value) => return value == ANSWER_YES,
        ShellOutcome::TimedOut => {
            tracing::warn!(%peer, "file sheet timed out; refusing the transfer");
            return false;
        }
        ShellOutcome::NoShell => {}
    }
    let title = wide(&format!("Oyna file transfer request ({peer})"));
    let mut text = format!("{peer} wants to send {} file(s):\n\n{list}", files.len());
    text.push_str(
        "\nFiles are saved to Downloads, quarantined, and never opened.\n\n\
         Yes = receive\nNo = refuse",
    );
    let body = wide(&text);

    let (tx, rx) = std::sync::mpsc::channel();
    let dialog_title = title.clone();
    std::thread::spawn(move || {
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                dialog_title.as_ptr(),
                MB_YESNO | MB_ICONWARNING | MB_SYSTEMMODAL | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        if tx.send(answer).is_err() {
            tracing::debug!("file prompt answer arrived after the timeout");
        }
    });

    match rx.recv_timeout(PROMPT_TIMEOUT) {
        Ok(IDYES) => true,
        Ok(_) => false,
        Err(_) => {
            tracing::warn!(%peer, "file prompt timed out; refusing the transfer");
            unsafe {
                let window = FindWindowW(std::ptr::null(), title.as_ptr());
                if !window.is_null() {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
            }
            false
        }
    }
}

/// How long the person has to compare the two screens.
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);

/// Asks the person at this PC whether the code and emblem on this screen match
/// the one on the device that wants to pair. Blocks, so call it from
/// `spawn_blocking`. No answer in [`PAIRING_TIMEOUT`] counts as "no". The
/// message-box fallback has no "Just this once" button.
pub fn ask_pairing(
    peer_name: &str,
    digits: &str,
    shapes: &[u8; 4],
    colors: &[u8; 4],
) -> PairingReply {
    const SHAPE_NAMES: [&str; 8] = [
        "circle", "square", "triangle", "diamond", "pentagon", "hexagon", "star", "plus",
    ];
    const COLOR_NAMES: [&str; 8] = [
        "orange", "yellow", "green", "cyan", "blue", "violet", "pink", "red",
    ];
    let prompt = ShellPrompt::Pairing {
        peer_name: peer_name.to_owned(),
        digits: digits.to_owned(),
        shapes: *shapes,
        colors: *colors,
    };
    match ask_shell(&prompt, PAIRING_TIMEOUT) {
        ShellOutcome::Answered(ANSWER_YES) => return PairingReply::Saved,
        ShellOutcome::Answered(ANSWER_MINE) => return PairingReply::Mine,
        ShellOutcome::Answered(ANSWER_ONCE) => return PairingReply::Once,
        ShellOutcome::Answered(_) => return PairingReply::Reject,
        ShellOutcome::TimedOut => {
            tracing::warn!("pairing sheet timed out; declining");
            return PairingReply::Reject;
        }
        ShellOutcome::NoShell => {}
    }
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
        if answer == IDYES {
            PairingReply::Saved
        } else {
            PairingReply::Reject
        }
    } else {
        tracing::warn!("pairing prompt timed out; declining");
        unsafe {
            let window = FindWindowW(std::ptr::null(), title_wide.as_ptr());
            if !window.is_null() {
                PostMessageW(window, WM_CLOSE, 0, 0);
            }
        }
        PairingReply::Reject
    }
}
