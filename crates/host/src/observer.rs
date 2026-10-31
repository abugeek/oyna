//! Session lifecycle events for a shell that shows state (menu bar, window).
//!
//! Every method has a no-op default, so a host without a UI passes
//! [`NoopObserver`] and ignores this module.

use std::net::SocketAddr;

/// Receives host events. Implementations must not block.
pub trait HostObserver: Send + Sync {
    /// A viewer began an OYN1 session.
    fn session_started(&self, _peer: SocketAddr) {}

    /// A viewer's session ended, for any reason.
    fn session_ended(&self, _peer: SocketAddr) {}

    /// The host cannot do something the person should know about, such as
    /// screen-recording or accessibility permission being missing.
    fn permission_problem(&self, _message: &str) {}
}

/// An observer that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl HostObserver for NoopObserver {}
