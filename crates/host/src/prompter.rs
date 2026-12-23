//! Asking the person at the host machine.
//!
//! The engine never blocks: every prompt returns a future the platform's
//! implementation may drive off a UI thread, and the Windows backend wraps its
//! native message box in `spawn_blocking`.

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;

/// A prompt future; boxed so [`HostPrompter`] stays object-safe.
pub type PromptFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What the host person allowed a viewer to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerDecision {
    /// Watch and control.
    Control,
    /// Watch only.
    ViewOnly,
    /// Refuse the viewer.
    Deny,
}

/// What the host person allowed a one-off, unpaired visitor to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OneOffDecision {
    /// Watch immediately, control after the ten-second delay.
    Control,
    /// Watch only.
    ViewOnly,
    /// Refuse the request.
    Deny,
}

/// One file a visitor asks to send, with its risk classification.
///
/// Built in the session from the validated `fileOffer`, so the prompt can name
/// every file and mark the types that can run code (plan 13 rule 7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePrompt {
    /// Validated basename, already stripped of any path.
    pub name: String,
    /// Declared size in bytes.
    pub size: u64,
    /// Why the name is risky, or `None` for an ordinary type.
    pub risk: Option<oyna_protocol::files::RiskKind>,
}

impl FilePrompt {
    /// The warning line for a risky type, or `None`.
    ///
    /// The wording is the plan's: "This file can run code", with the category
    /// in brackets so the person knows what to expect.
    #[must_use]
    pub fn warning(&self) -> Option<String> {
        self.risk
            .map(|kind| format!("{} ({kind})", oyna_protocol::files::risk::WARNING))
    }
}

/// Consent prompts shown at the host machine.
pub trait HostPrompter: Send + Sync {
    /// Asks whether a viewer that already authenticated may be served.
    fn confirm_viewer(&self, peer: SocketAddr) -> PromptFuture<'_, ViewerDecision>;

    /// The same for a saved device set to "Ask me each time", whose identity
    /// is proved. The default ignores which device it is.
    fn confirm_known(
        &self,
        peer: SocketAddr,
        _public_key: [u8; 32],
    ) -> PromptFuture<'_, ViewerDecision> {
        self.confirm_viewer(peer)
    }

    /// Asks whether an unknown device may have one-off access.
    fn ask_one_off(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision>;

    /// Asks whether an unknown device may join as a controller-only guest
    /// (Phase 3 plan 03, P3).
    ///
    /// The sheet should say "<device> wants to join with a controller". The
    /// default asks the ordinary one-off question, so a platform that has not
    /// learned the role yet still works; the answer means the same thing
    /// either way, because the role itself comes from the viewer's hello.
    fn ask_controller_guest(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        self.ask_one_off(peer)
    }

    /// After a one-off visitor was allowed: may this device be remembered?
    fn ask_remember(&self, peer: SocketAddr) -> PromptFuture<'_, bool>;

    /// Asks whether an unknown device may have one-off access, with the name
    /// it gave in its hello.
    ///
    /// `name` is the visitor's own claim (`oyna_protocol::hello_device_name`):
    /// a prompt shows it as what the device calls itself, beside the address,
    /// and never as one of the host's devices. The default ignores the name,
    /// so a platform that has not learned to show it asks as before.
    fn ask_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
        controller_only: bool,
    ) -> PromptFuture<'_, OneOffDecision> {
        let _ = name;
        if controller_only {
            self.ask_controller_guest(peer)
        } else {
            self.ask_one_off(peer)
        }
    }

    /// [`HostPrompter::ask_remember`] with the name the visitor gave, under
    /// the same rule as [`HostPrompter::ask_visitor`].
    fn ask_remember_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
    ) -> PromptFuture<'_, bool> {
        let _ = name;
        self.ask_remember(peer)
    }

    /// Asks whether a one-off visitor may send this transfer.
    ///
    /// There is no default that allows: a platform without a window for this
    /// question refuses, because a visitor's file must never arrive unseen.
    fn confirm_files(&self, _peer: SocketAddr, _files: &[FilePrompt]) -> PromptFuture<'_, bool> {
        Box::pin(async { false })
    }
}

/// How a prompt names a visitor in one line: the name it gave, in quotes so
/// it reads as a claim, then the address it came from. Without a name, the
/// address alone.
#[must_use]
pub fn visitor_label(peer: SocketAddr, name: Option<&str>) -> String {
    match name {
        Some(name) => format!("\u{201C}{name}\u{201D} ({})", peer.ip()),
        None => peer.to_string(),
    }
}
