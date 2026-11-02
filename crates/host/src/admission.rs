//! Admission: how many viewers a host serves, and what each one may do.
//!
//! A connection reserves a slot before its TLS/hello exchange, so viewers
//! beyond the cap cannot race the served ones into capture setup. A viewer
//! that finds no slot still gets an answer: the hello is read and rejected
//! with the protocol's busy status, instead of leaving the TCP connection
//! queued behind the active session.
//!
//! The same status means "the host person declined": no dedicated refusal code
//! exists that old clients parse.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use oyna_protocol::{ACK_STATUS_BUSY, Hello, TYPE_HELLO};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::backend::Backends;
use crate::engine::EngineConfig;
use crate::permissions::HostAction;
use crate::prompter::{HostPrompter, ViewerDecision};
use crate::session::{self, MediaKeys, TrustSync, read_packet};

/// How long a one-off viewer waits before it may control the host.
pub const ONE_OFF_CONTROL_DELAY: Duration = Duration::from_secs(10);

/// A viewer slot, released on every exit path.
#[derive(Debug)]
pub struct ViewerSlot(Arc<AtomicUsize>);

impl ViewerSlot {
    /// Takes a slot unless `max` viewers are already being served.
    #[must_use]
    pub fn acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        active
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < max).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(Arc::clone(active)))
    }
}

impl Drop for ViewerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What the viewer may do once served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerAccess {
    view_only: bool,
    /// Input is ignored until this instant; one-off sessions get ten seconds.
    control_after: Instant,
    /// The device record grants [`oyna_core::Permissions::FILES`] and the
    /// session is mutually authenticated. Watch-only still overrides it.
    files: bool,
    /// An unpaired visitor, even after the control delay. Their file transfer
    /// is allowed by the table but the session still asks per transfer.
    one_off: bool,
}

impl ViewerAccess {
    /// Full access from `now`, subject to `--view-only`.
    #[must_use]
    pub const fn new(view_only: bool, now: Instant) -> Self {
        Self {
            view_only,
            control_after: now,
            files: false,
            one_off: false,
        }
    }

    /// Whether the viewer is watch-only.
    #[must_use]
    pub const fn view_only(self) -> bool {
        self.view_only
    }

    /// When input becomes allowed, whatever [`ViewerAccess::view_only`] says.
    #[must_use]
    pub const fn control_after(self) -> Instant {
        self.control_after
    }

    /// Allows file transfers, when the rest of the access allows it too.
    ///
    /// Only an authenticated device session with the `files` permission calls
    /// this. Legacy pairing, plain connections and one-off visitors do not, so
    /// they never see the `files` capability.
    pub const fn grant_files(&mut self) {
        self.files = true;
    }

    /// Marks an unpaired visitor. Admission calls this on the one-off path.
    pub const fn mark_one_off(&mut self) {
        self.one_off = true;
    }

    /// Whether this is an unpaired visitor.
    #[must_use]
    pub const fn one_off(self) -> bool {
        self.one_off
    }

    /// Whether the viewer holds the `files` grant, whatever the clock says.
    ///
    /// [`ViewerAccess::files_allowed`] is the decision; this is the state the
    /// central permission table reads.
    #[must_use]
    pub const fn files_granted(self) -> bool {
        self.files
    }

    /// Whether this viewer may send files at `now`.
    ///
    /// Files are part of control: a watch-only session writes nothing, and the
    /// one-off control delay applies here as it does to input. A device that
    /// has `files` but not `control` arrives as watch-only and is refused.
    /// This is a thin wrapper over [`ViewerAccess::allows`], which owns the
    /// decision.
    #[must_use]
    pub fn files_allowed(self, now: Instant) -> bool {
        self.allows(HostAction::FileTransfer, now)
    }

    /// Takes control away, e.g. the device lacks the control permission.
    pub const fn force_view_only(&mut self) {
        self.view_only = true;
    }

    /// Delays control by `delay` from now; the one-off path uses this.
    pub fn delay_control(&mut self, delay: Duration) {
        self.delay_control_at(Instant::now(), delay);
    }

    /// [`ViewerAccess::delay_control`] with the clock supplied, so tests are
    /// deterministic.
    pub fn delay_control_at(&mut self, now: Instant, delay: Duration) {
        self.control_after = now + delay;
    }

    /// Whether input is allowed at `now`.
    ///
    /// A thin wrapper over [`ViewerAccess::allows`]: every control action in
    /// the table shares one gate, so pointer input is representative. Use
    /// [`ViewerAccess::allows`] for a specific action.
    #[must_use]
    pub fn control_allowed(self, now: Instant) -> bool {
        self.allows(HostAction::PointerInput, now)
    }
}

/// The admission settings a host runs with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionPolicy {
    /// Concurrent viewers.
    pub max_viewers: usize,
    /// Ask the host person before each viewer is served.
    pub require_consent: bool,
    /// Every viewer is watch-only.
    pub view_only: bool,
}

impl AdmissionPolicy {
    /// A paired device is already trusted: the consent prompt exists to ask a
    /// person before a stranger sees the screen, not on every daily connect.
    #[must_use]
    pub fn for_trusted(config: &EngineConfig) -> Self {
        let mut policy = Self::from_config(config);
        policy.require_consent = false;
        policy
    }

    /// The policy the engine runs.
    #[must_use]
    pub const fn from_config(config: &EngineConfig) -> Self {
        Self {
            max_viewers: config.max_viewers,
            require_consent: config.require_consent,
            view_only: config.view_only,
        }
    }

    /// Slots actually enforced; zero would serve nobody.
    #[must_use]
    pub const fn slots(self) -> usize {
        if self.max_viewers == 0 {
            1
        } else {
            self.max_viewers
        }
    }
}

/// Applies `--view-only` and the optional consent prompt. `None` refuses.
pub async fn authorize_viewer(
    peer: SocketAddr,
    policy: AdmissionPolicy,
    prompter: &dyn HostPrompter,
) -> Option<ViewerAccess> {
    let mut access = ViewerAccess::new(policy.view_only, Instant::now());
    if policy.require_consent {
        match prompter.confirm_viewer(peer).await {
            ViewerDecision::Deny => {
                tracing::warn!(%peer, "host user refused the viewer");
                return None;
            }
            ViewerDecision::ViewOnly => access.force_view_only(),
            ViewerDecision::Control => {}
        }
    }
    Some(access)
}

/// Rejects the viewer when over the limit or refused by the host user,
/// otherwise serves it. The caller keeps the viewer slot until this returns.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(crate) async fn admit_and_serve<S>(
    stream: S,
    peer: SocketAddr,
    config: &EngineConfig,
    backends: &Backends,
    has_slot: bool,
    keys: MediaKeys<'_>,
    force_view_only: bool,
    files: bool,
    control_delay: Option<Duration>,
    trust: Option<&TrustSync>,
    trusted: bool,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !has_slot {
        return reject_busy(stream, peer).await;
    }
    let policy = if trusted {
        AdmissionPolicy::for_trusted(config)
    } else {
        AdmissionPolicy::from_config(config)
    };
    let Some(mut access) = authorize_viewer(peer, policy, &*backends.prompter).await else {
        return reject_with(stream, peer, ACK_STATUS_BUSY).await;
    };
    if !trusted {
        access.mark_one_off();
    }
    if force_view_only {
        access.force_view_only();
    }
    if files {
        access.grant_files();
    }
    if let Some(delay) = control_delay {
        access.delay_control(delay);
    }
    session::serve_client(stream, peer, config, backends, access, keys, trust).await
}

/// Reads the new client's hello and answers with the protocol's busy status
/// instead of leaving the TCP connection queued behind the active session.
pub(crate) async fn reject_busy<S>(stream: S, peer: SocketAddr) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tracing::warn!(%peer, "host is at its viewer limit; rejecting client");
    reject_with(stream, peer, ACK_STATUS_BUSY).await
}

/// Answers the hello with `status`. A viewer the host user declined also gets
/// the busy status.
pub(crate) async fn reject_with<S>(
    mut stream: S,
    peer: SocketAddr,
    status: u8,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (kind, payload) = tokio::time::timeout(Duration::from_secs(5), read_packet(&mut stream))
        .await
        .map_err(|_| "busy handshake timed out".to_string())?
        .map_err(|error| format!("read hello: {error}"))?;
    if kind != TYPE_HELLO {
        return Err(format!("expected hello, got packet type {kind}"));
    }
    let hello = Hello::parse(&payload).ok_or_else(|| "malformed hello".to_string())?;
    tracing::debug!(%peer, codec = hello.codec, status, "rejecting client");
    let ack = oyna_protocol::hello_ack(status, hello.codec, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0);
    stream
        .write_all(&ack)
        .await
        .map_err(|error| format!("write busy ack: {error}"))?;
    stream
        .flush()
        .await
        .map_err(|error| format!("flush busy ack: {error}"))
}
