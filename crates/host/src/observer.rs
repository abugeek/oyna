//! Session lifecycle events for a shell that shows state (menu bar, window).
//!
//! Every method has a no-op default, so a host without a UI passes
//! [`NoopObserver`] and ignores this module.

use std::net::SocketAddr;

pub use oyna_core::history::SessionKind;

/// Who a viewer is, as far as this host knows, for the banner and the list
/// of past sessions. An address alone never names a person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerLabel {
    /// The name the trust record shows (a nickname when one is set); `None`
    /// for a visitor this host has no record of.
    pub name: Option<String>,
    /// How the viewer was let in.
    pub kind: SessionKind,
    /// The device's public key when it has a trust record or a "Just this
    /// once" pairing, so a shell can mark that device as connected now in its
    /// list. `None` for a visitor.
    pub public_key: Option<[u8; 32]>,
}

/// Receives host events. Implementations must not block.
pub trait HostObserver: Send + Sync {
    /// A viewer was admitted to an OYN1 session.
    ///
    /// `can_control` is the admission decision at this moment. A one-off
    /// visitor starts watch-only and gains control after the delay; that later
    /// transition is not reported again.
    fn session_started(&self, _peer: SocketAddr, _can_control: bool) {}

    /// Who the viewer that [`HostObserver::session_started`] just reported
    /// is. Always sent right after it, for the same `peer`.
    fn session_identified(&self, _peer: SocketAddr, _viewer: &ViewerLabel) {}

    /// A normal session or a promoted pre-connect, before media is released.
    /// Stays active through pauses until session_ended.
    fn session_activated(&self, _peer: SocketAddr) {}

    /// A viewer's session ended, for any reason.
    fn session_ended(&self, _peer: SocketAddr) {}

    /// A file transfer finished: `names` are the files as saved on disk.
    ///
    /// The Mac shell turns this into the "Received 3 files" banner with "Show
    /// in Finder". Nothing is opened, executed or revealed by the engine.
    fn files_received(&self, _peer: SocketAddr, _saved: u16, _names: &[String]) {}

    /// A transfer this computer started to the viewer ended (see
    /// `SessionCoordinator::send_files`). The app shows "Sent 3 files to
    /// Abu's iPhone" or why not.
    fn files_sent(&self, _peer: SocketAddr, _outcome: &crate::outgoing_files::SendFilesOutcome) {}

    /// The host cannot do something the person should know about, such as
    /// screen-recording or accessibility permission being missing.
    fn permission_problem(&self, _message: &str) {}

    /// A viewer attached a pad and the host could not give it a slot.
    ///
    /// `reason` says why: no free slot, a kind this host does not emulate, or
    /// no permission. The shell uses it to offer the controller driver when
    /// that is the missing piece (plan 04 M4), which is why it is reported
    /// rather than only logged.
    fn pad_refused(&self, _peer: SocketAddr, _reason: oyna_protocol::PadAssignReason) {}
}

/// An observer that ignores everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopObserver;

impl HostObserver for NoopObserver {}
