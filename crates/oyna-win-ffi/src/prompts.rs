//! The shell shows the host's prompts itself (ABI 6).
//!
//! Without callbacks, the engine asks with native message boxes
//! (`windows-host/src/consent.rs`). With them, the consent question (F5) and
//! the host's half of pairing (F2) reach the WinUI app, which shows its own
//! sheets and answers with [`oyna_host_answer_prompt`]. The waiting and the
//! timeouts stay in the engine: an unanswered prompt is cancelled through the
//! cancel callback and counts as a refusal.
//!
//! # Threading
//!
//! Both callbacks run on an engine worker thread, never the UI thread; the
//! shell must post to its own thread and return quickly. Clearing the
//! callbacks waits for a callback that is running, so after
//! `oyna_host_set_prompt_callbacks(NULL, NULL, NULL)` returns, neither is
//! called again and `user_data` may be freed.

use std::ffi::c_void;

/// The prompt is the consent question: `peer` is the asker's address,
/// `shapes` and `colors` are null, and `digits` is null or, since ABI 19, the
/// name a one-off visitor gave for itself (its own claim, never checked: show
/// it as what the device calls itself). Answer with
/// [`OYNA_PROMPT_DENY`], [`OYNA_PROMPT_VIEW_ONLY`] or [`OYNA_PROMPT_CONTROL`].
pub const OYNA_PROMPT_CONSENT: i32 = 0;
/// The prompt is the host's half of pairing: `peer` is the other device's
/// name, `digits` six ASCII digits, `shapes` and `colors` four bytes each.
/// Answer with [`OYNA_PROMPT_YES`], [`OYNA_PROMPT_MINE`], [`OYNA_PROMPT_ONCE`]
/// or [`OYNA_PROMPT_NO`].
pub const OYNA_PROMPT_PAIRING: i32 = 1;
/// The prompt asks whether to remember a one-off visitor that was just let
/// in (ABI 17): `peer` is its address, `digits` null or (ABI 19) the name it
/// gave as for [`OYNA_PROMPT_CONSENT`], the rest null. Answer
/// [`OYNA_PROMPT_YES`] to remember it, anything else for this visit only.
pub const OYNA_PROMPT_REMEMBER: i32 = 2;
/// The prompt asks whether a one-off visitor may send files (ABI 17): `peer`
/// is its address, `digits` the list, one file per line with a `!!` line
/// under a risky one, `shapes` and `colors` null. Answer [`OYNA_PROMPT_YES`]
/// to receive, anything else to refuse.
pub const OYNA_PROMPT_FILES: i32 = 3;

/// Consent: refuse.
pub const OYNA_PROMPT_DENY: i32 = 0;
/// Consent: watch only.
pub const OYNA_PROMPT_VIEW_ONLY: i32 = 1;
/// Consent: watch, and control after the ten-second delay.
pub const OYNA_PROMPT_CONTROL: i32 = 2;
/// Pairing: the codes differ.
pub const OYNA_PROMPT_NO: i32 = 0;
/// Pairing: the codes match; save the device one-to-one.
pub const OYNA_PROMPT_YES: i32 = 1;
/// Pairing: the codes match, for this visit only (nothing stored, no unlock).
pub const OYNA_PROMPT_ONCE: i32 = 2;
/// Pairing: the codes match; add to My Devices.
pub const OYNA_PROMPT_MINE: i32 = 3;

/// Shows prompt `id`. Strings are NUL-terminated UTF-8 valid for the call.
pub type OynaHostPromptCallback = Option<
    unsafe extern "C" fn(
        user_data: *mut c_void,
        id: u32,
        kind: i32,
        peer: *const std::ffi::c_char,
        digits: *const std::ffi::c_char,
        shapes: *const u8,
        colors: *const u8,
    ),
>;

/// Closes prompt `id`: it timed out, and a late answer is ignored.
pub type OynaHostPromptCancelCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, id: u32)>;

/// Route the host's prompts to the shell, or back to message boxes when
/// `on_prompt` is null. Process-wide; it applies to hosts started before or
/// after the call.
///
/// # Safety
///
/// The callbacks must be safe to call from any thread with `user_data` until
/// this function is called again with a null `on_prompt` and has returned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_host_set_prompt_callbacks(
    on_prompt: OynaHostPromptCallback,
    on_cancel: OynaHostPromptCancelCallback,
    user_data: *mut c_void,
) -> i32 {
    engine::set(on_prompt, on_cancel, user_data)
}

/// Answer prompt `id`. Returns `OYNA_ERROR_NOT_AVAILABLE` when nobody is
/// waiting for it any more (it timed out or was already answered).
#[unsafe(no_mangle)]
pub extern "C" fn oyna_host_answer_prompt(id: u32, answer: i32) -> i32 {
    engine::answer(id, answer)
}

#[cfg(windows)]
mod engine {
    use std::ffi::{CString, c_void};
    use std::sync::{Arc, RwLock};

    use oyna_windows_host::consent::{self, PromptShell, ShellPrompt};

    use super::{
        OYNA_PROMPT_CONSENT, OYNA_PROMPT_FILES, OYNA_PROMPT_PAIRING, OYNA_PROMPT_REMEMBER,
        OynaHostPromptCallback, OynaHostPromptCancelCallback,
    };
    use crate::{OYNA_ERROR_NOT_AVAILABLE, OYNA_OK};

    #[derive(Clone, Copy)]
    struct Callbacks {
        on_prompt: unsafe extern "C" fn(
            *mut c_void,
            u32,
            i32,
            *const std::ffi::c_char,
            *const std::ffi::c_char,
            *const u8,
            *const u8,
        ),
        on_cancel: Option<unsafe extern "C" fn(*mut c_void, u32)>,
        /// The shell's pointer, kept as an integer so the struct is `Send`.
        user_data: usize,
    }

    /// Held for reading while a callback runs, so clearing waits for it.
    static CALLBACKS: RwLock<Option<Callbacks>> = RwLock::new(None);

    struct FfiShell;

    impl PromptShell for FfiShell {
        fn show(&self, id: u32, prompt: &ShellPrompt) -> bool {
            let Ok(guard) = CALLBACKS.read() else {
                return false;
            };
            let Some(callbacks) = *guard else {
                return false;
            };
            let user_data = callbacks.user_data as *mut c_void;
            match prompt {
                ShellPrompt::Consent { peer, name } | ShellPrompt::Remember { peer, name } => {
                    let kind = if matches!(prompt, ShellPrompt::Consent { .. }) {
                        OYNA_PROMPT_CONSENT
                    } else {
                        OYNA_PROMPT_REMEMBER
                    };
                    let Ok(peer) = CString::new(peer.to_string()) else {
                        return false;
                    };
                    // ABI 19: the visitor's own name rides in `digits`. The
                    // hello decoder already removed control characters, so a
                    // NUL cannot be in it; a name that fails anyway is
                    // dropped rather than refusing the prompt.
                    let name = name.as_deref().and_then(|name| CString::new(name).ok());
                    let name_ptr = name.as_ref().map_or(std::ptr::null(), |name| name.as_ptr());
                    // SAFETY: the shell promised the callback stays valid
                    // until it clears it, which waits for this read guard.
                    unsafe {
                        (callbacks.on_prompt)(
                            user_data,
                            id,
                            kind,
                            peer.as_ptr(),
                            name_ptr,
                            std::ptr::null(),
                            std::ptr::null(),
                        );
                    }
                }
                ShellPrompt::Files { peer, files } => {
                    let (Ok(peer), Ok(files)) = (
                        CString::new(peer.to_string()),
                        CString::new(files.replace('\0', "")),
                    ) else {
                        return false;
                    };
                    // SAFETY: as above; the strings outlive the call.
                    unsafe {
                        (callbacks.on_prompt)(
                            user_data,
                            id,
                            OYNA_PROMPT_FILES,
                            peer.as_ptr(),
                            files.as_ptr(),
                            std::ptr::null(),
                            std::ptr::null(),
                        );
                    }
                }
                ShellPrompt::Pairing {
                    peer_name,
                    digits,
                    shapes,
                    colors,
                } => {
                    let (Ok(peer), Ok(digits)) = (
                        CString::new(peer_name.as_str()),
                        CString::new(digits.as_str()),
                    ) else {
                        return false;
                    };
                    // SAFETY: as above; the arrays outlive the call.
                    unsafe {
                        (callbacks.on_prompt)(
                            user_data,
                            id,
                            OYNA_PROMPT_PAIRING,
                            peer.as_ptr(),
                            digits.as_ptr(),
                            shapes.as_ptr(),
                            colors.as_ptr(),
                        );
                    }
                }
            }
            true
        }

        fn cancel(&self, id: u32) {
            let Ok(guard) = CALLBACKS.read() else {
                return;
            };
            if let Some(Callbacks {
                on_cancel: Some(on_cancel),
                user_data,
                ..
            }) = *guard
            {
                // SAFETY: as in `show`.
                unsafe { on_cancel(user_data as *mut c_void, id) };
            }
        }
    }

    pub(super) fn set(
        on_prompt: OynaHostPromptCallback,
        on_cancel: OynaHostPromptCancelCallback,
        user_data: *mut c_void,
    ) -> i32 {
        let next = on_prompt.map(|on_prompt| Callbacks {
            on_prompt,
            on_cancel,
            user_data: user_data as usize,
        });
        let routed = next.is_some();
        match CALLBACKS.write() {
            Ok(mut slot) => *slot = next,
            Err(error) => {
                crate::strings::set_last_error(&format!("prompt callbacks are poisoned: {error}"));
                return crate::OYNA_ERROR_INTERNAL;
            }
        }
        consent::set_shell(routed.then(|| Arc::new(FfiShell) as Arc<dyn PromptShell>));
        tracing::info!(routed, "host prompts routed");
        OYNA_OK
    }

    pub(super) fn answer(id: u32, answer: i32) -> i32 {
        if consent::answer(id, answer) {
            OYNA_OK
        } else {
            crate::strings::set_last_error("nobody is waiting for that prompt");
            OYNA_ERROR_NOT_AVAILABLE
        }
    }
}

#[cfg(not(windows))]
mod engine {
    use std::ffi::c_void;

    use super::{OynaHostPromptCallback, OynaHostPromptCancelCallback};
    use crate::OYNA_ERROR_NOT_AVAILABLE;

    pub(super) fn set(
        _on_prompt: OynaHostPromptCallback,
        _on_cancel: OynaHostPromptCancelCallback,
        _user_data: *mut c_void,
    ) -> i32 {
        crate::strings::set_last_error("sharing this PC is Windows-only");
        OYNA_ERROR_NOT_AVAILABLE
    }

    pub(super) fn answer(_id: u32, _answer: i32) -> i32 {
        crate::strings::set_last_error("sharing this PC is Windows-only");
        OYNA_ERROR_NOT_AVAILABLE
    }
}
