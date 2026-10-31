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

/// Consent prompts shown at the host machine.
pub trait HostPrompter: Send + Sync {
    /// Asks whether a viewer that already authenticated may be served.
    fn confirm_viewer(&self, peer: SocketAddr) -> PromptFuture<'_, ViewerDecision>;

    /// Asks whether an unknown device may have one-off access.
    fn ask_one_off(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision>;

    /// After a one-off visitor was allowed: may this device be remembered?
    fn ask_remember(&self, peer: SocketAddr) -> PromptFuture<'_, bool>;
}
