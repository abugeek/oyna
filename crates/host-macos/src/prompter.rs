//! The terminal prompts for a command-line host.
//!
//! The engine asks at most three questions: may a paired-but-unconfirmed viewer
//! connect (`--require-consent`), may an unknown device have one-off access, and
//! should that visitor be remembered. The Swift CLI answers them on the
//! terminal with a timeout; so does this, with the rig switches
//! (`--accept-pairing`, `--accept-one-off`, `--pair-typed`) taking the same
//! shortcuts so scripts keep working.
//!
//! Every prompt runs on the blocking pool: the session task keeps servicing the
//! socket while a person reads the line.

use std::fmt::Write as _;
use std::future::Future;
use std::io::Write as _;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::mpsc;
use std::time::Duration;

use oyna_core::Emblem;
use oyna_device::{PairingAnswer, PairingPrompt, PairingRequest};
use oyna_host_engine::{FilePrompt, HostPrompter, OneOffDecision, PromptFuture, ViewerDecision};

/// How long the terminal waits for an answer to a pairing prompt.
const PAIRING_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the terminal waits for an answer to a viewer prompt.
const CONSENT_TIMEOUT: Duration = Duration::from_secs(25);

/// What the command line allows without asking.
#[derive(Debug, Clone, Copy, Default)]
pub struct PromptSwitches {
    /// `--accept-pairing`: complete the next comparison without asking.
    pub accept_pairing: bool,
    /// `--pair-typed`: show this device's code instead of comparing.
    pub pair_typed: bool,
    /// `--accept-one-off`: serve one-off requests with control, no prompt.
    pub accept_one_off: bool,
}

/// The terminal implementation of both prompt traits.
#[derive(Debug, Clone, Copy, Default)]
pub struct CliPrompter {
    /// The rig shortcuts.
    pub switches: PromptSwitches,
}

impl CliPrompter {
    /// A prompter for the flags the host was started with.
    #[must_use]
    pub const fn new(switches: PromptSwitches) -> Self {
        Self { switches }
    }
}

impl HostPrompter for CliPrompter {
    fn confirm_viewer(&self, peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async move {
            if self.switches.accept_one_off {
                return ViewerDecision::Control;
            }
            match ask_viewer(
                &format!("{peer} wants to view this screen"),
                CONSENT_TIMEOUT,
            )
            .await
            {
                PromptAnswer::Control => ViewerDecision::Control,
                PromptAnswer::ViewOnly => ViewerDecision::ViewOnly,
                PromptAnswer::Deny => ViewerDecision::Deny,
            }
        })
    }

    fn ask_one_off(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async move {
            if self.switches.accept_one_off {
                tracing::info!(%peer, "auto-accepting one-off access (--accept-one-off)");
                return OneOffDecision::Control;
            }
            match ask_viewer(
                &format!("{peer} is not a trusted device and asks for one-off access"),
                CONSENT_TIMEOUT,
            )
            .await
            {
                PromptAnswer::Control => OneOffDecision::Control,
                PromptAnswer::ViewOnly => OneOffDecision::ViewOnly,
                PromptAnswer::Deny => OneOffDecision::Deny,
            }
        })
    }

    fn confirm_files(&self, peer: SocketAddr, files: &[FilePrompt]) -> PromptFuture<'_, bool> {
        let files = files.to_vec();
        Box::pin(async move {
            if self.switches.accept_one_off {
                tracing::info!(%peer, "auto-accepting a visitor file transfer (--accept-one-off)");
                return true;
            }
            if !is_terminal() {
                return false;
            }
            let mut question = format!("{peer} wants to send {} file(s):\n", files.len());
            for file in files.iter().take(16) {
                // Formatting into a String cannot fail; this is not I/O.
                let _ = writeln!(question, "  {} ({} bytes)", file.name, file.size);
                if let Some(warning) = file.warning() {
                    let _ = writeln!(question, "    {warning}");
                }
            }
            if files.len() > 16 {
                let _ = writeln!(question, "  … and {} more", files.len() - 16);
            }
            question.push_str("Files are quarantined and never opened. Receive? [y/N] ");
            ask_line(&question, CONSENT_TIMEOUT)
                .await
                .is_some_and(|answer| {
                    let answer = answer.trim().to_ascii_lowercase();
                    answer == "y" || answer == "yes"
                })
        })
    }

    fn ask_remember(&self, peer: SocketAddr) -> PromptFuture<'_, bool> {
        Box::pin(async move {
            if self.switches.accept_one_off || !is_terminal() {
                return false;
            }
            ask_line(
                &format!("Remember {peer} as a trusted device? [y/N] "),
                CONSENT_TIMEOUT,
            )
            .await
            .is_some_and(|answer| answer.to_ascii_lowercase().starts_with('y'))
        })
    }
}

impl PairingPrompt for CliPrompter {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            let emblem = Emblem::from_seed(&request.emblem_seed);
            let shown = format!(
                "{} wants to pair.\ncode {}  emblem shapes {:?} colors {:?}",
                request.peer_name, request.digits, emblem.shapes, emblem.colors
            );
            if self.switches.accept_pairing {
                tracing::info!(peer = %request.peer_name, "auto-accepting pairing (--accept-pairing)");
                return if self.switches.pair_typed {
                    PairingAnswer::ShowOnly
                } else {
                    PairingAnswer::Accept(oyna_core::PairingTier::Mine)
                };
            }
            if self.switches.pair_typed {
                // The other device shows the code and this person types it.
                if let Some(code) = ask_line(
                    &format!("{shown}\nType the code shown on the other device: "),
                    PAIRING_TIMEOUT,
                )
                .await
                {
                    return PairingAnswer::EnterCode(code.trim().to_owned());
                }
                return PairingAnswer::Reject;
            }
            match ask_line(&format!("{shown}\nAllow? [y/N] "), PAIRING_TIMEOUT).await {
                Some(answer) if answer.to_ascii_lowercase().starts_with('y') => {
                    PairingAnswer::Accept(oyna_core::PairingTier::Mine)
                }
                Some(_) => PairingAnswer::Reject,
                None => {
                    tracing::warn!("pairing prompt timed out");
                    PairingAnswer::Reject
                }
            }
        })
    }
}

/// What the person chose for a viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PromptAnswer {
    /// Watch and control.
    Control,
    /// Watch only.
    ViewOnly,
    /// Refuse.
    Deny,
}

/// Three-way consent question, defaulting to refusing.
async fn ask_viewer(label: &str, timeout: Duration) -> PromptAnswer {
    if !is_terminal() {
        // A launchd/SSH host has nobody to ask; refusing is the only safe answer
        // and matches the Swift CLI's timed-out dialog.
        tracing::warn!("no terminal to ask about {label}; refusing");
        return PromptAnswer::Deny;
    }
    let prompt = format!("{label}.\n[c]ontrol / [w]atch only / [r]efuse [r] ");
    match ask_line(&prompt, timeout).await {
        Some(answer) => parse_viewer_answer(&answer),
        None => PromptAnswer::Deny,
    }
}

/// Maps a typed answer to a decision; anything unrecognised refuses.
fn parse_viewer_answer(answer: &str) -> PromptAnswer {
    match answer.trim().to_ascii_lowercase().as_str() {
        "c" | "control" | "y" | "yes" => PromptAnswer::Control,
        "w" | "watch" | "watch only" => PromptAnswer::ViewOnly,
        _ => PromptAnswer::Deny,
    }
}

/// Prints `prompt` and reads one line, with a timeout.
///
/// `None` means the person did not answer in time (or stdin ended), which every
/// caller treats as the safe answer.
async fn ask_line(prompt: &str, timeout: Duration) -> Option<String> {
    let prompt = prompt.to_owned();
    tokio::task::spawn_blocking(move || {
        print!("{prompt}");
        if std::io::stdout().flush().is_err() {
            return None;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let read = std::io::stdin().read_line(&mut line);
            let _ = tx.send(read.map(|_| line));
        });
        match rx.recv_timeout(timeout) {
            Ok(Ok(line)) if !line.trim().is_empty() => Some(line),
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

/// Whether stdin is a terminal, so a prompt can actually be answered.
fn is_terminal() -> bool {
    use std::io::IsTerminal as _;

    if cfg!(test) {
        return false;
    }
    std::io::stdin().is_terminal()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn rig_switches_answer_without_a_terminal() {
        let control = CliPrompter::new(PromptSwitches {
            accept_pairing: false,
            pair_typed: false,
            accept_one_off: true,
        });
        let peer: SocketAddr = "192.0.2.10:5000".parse().expect("peer");
        assert_eq!(
            control.ask_one_off(peer).await,
            OneOffDecision::Control,
            "--accept-one-off serves one-off requests without asking"
        );
        assert_eq!(
            control.confirm_viewer(peer).await,
            ViewerDecision::Control,
            "--accept-one-off also answers the consent prompt"
        );
        // Remembering is never automatic, even on the rig.
        assert!(!control.ask_remember(peer).await);
    }

    #[tokio::test]
    async fn pairing_switch_answers_accept_or_show_only() {
        let accept = CliPrompter::new(PromptSwitches {
            accept_pairing: true,
            pair_typed: false,
            accept_one_off: false,
        });
        let show = CliPrompter::new(PromptSwitches {
            accept_pairing: true,
            pair_typed: true,
            accept_one_off: false,
        });
        let request = PairingRequest {
            peer_name: "STUDIO-PC".to_owned(),
            digits: "123456".to_owned(),
            emblem_seed: [1u8; oyna_core::EMBLEM_SEED_LEN],
        };
        assert_eq!(
            accept.confirm(request.clone()).await,
            PairingAnswer::Accept(oyna_core::PairingTier::Mine)
        );
        assert_eq!(
            show.confirm(request).await,
            PairingAnswer::ShowOnly,
            "--pair-typed shows this device's code instead of comparing"
        );
    }

    #[tokio::test]
    async fn without_a_terminal_every_prompt_refuses() {
        // Test processes have stdin redirected, so this exercises the launchd
        // path: refuse rather than wait for a person who is not there.
        let prompter = CliPrompter::default();
        let peer: SocketAddr = "192.0.2.11:5000".parse().expect("peer");
        assert_eq!(prompter.ask_one_off(peer).await, OneOffDecision::Deny);
        assert_eq!(prompter.confirm_viewer(peer).await, ViewerDecision::Deny);
        assert!(!prompter.ask_remember(peer).await);
    }

    #[test]
    fn typed_answers_map_to_the_three_decisions() {
        assert_eq!(parse_viewer_answer("c\n"), PromptAnswer::Control);
        assert_eq!(parse_viewer_answer("Control"), PromptAnswer::Control);
        assert_eq!(parse_viewer_answer("w"), PromptAnswer::ViewOnly);
        assert_eq!(parse_viewer_answer("r"), PromptAnswer::Deny);
        assert_eq!(parse_viewer_answer(""), PromptAnswer::Deny);
        assert_eq!(parse_viewer_answer("yes please"), PromptAnswer::Deny);
    }
}
