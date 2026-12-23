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
use crate::resume::ResumeTokenStore;
use crate::session::{self, MediaKeys, TrustSync, read_packet};
use crate::takeover::{ActiveSessionInfo, SessionCoordinator};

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
#[allow(clippy::struct_excessive_bools)] // a profile is a set of flags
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
    /// The viewer joined as a controller-only guest (Phase 3 plan 03, P3): its
    /// pads are injected and everything else is refused, whatever the rest of
    /// the access says.
    controller_only: bool,
    /// Whether this session is permitted to read or write the host clipboard.
    /// Defaults to `true` for legacy/pinned sessions; cleared for device
    /// sessions whose peer record omits [`oyna_core::Permissions::CLIPBOARD`].
    clipboard: bool,
    /// Whether this session may fetch a device-card picture
    /// ([`HostAction::Thumbnail`]). Defaults to `true` (the permission table
    /// still limits it to devices with control); cleared for a trusted device
    /// that is someone else's (Saved), so a live picture of this screen goes
    /// only to the person's own devices.
    thumbnails: bool,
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
            controller_only: false,
            clipboard: true,
            thumbnails: true,
        }
    }

    /// Denies clipboard read/write for this session (e.g. a Saved device or a
    /// Personal device whose `CLIPBOARD` permission was revoked).
    pub fn deny_clipboard(&mut self) {
        self.clipboard = false;
    }

    /// Denies device-card pictures for this session: the peer is a trusted
    /// device that belongs to someone else.
    pub const fn deny_thumbnails(&mut self) {
        self.thumbnails = false;
    }

    /// Whether this session may be sent a device-card picture at all.
    #[must_use]
    pub const fn thumbnails_granted(self) -> bool {
        self.thumbnails
    }

    /// Whether clipboard access is granted by the peer's permission set.
    #[must_use]
    pub const fn clipboard_granted(self) -> bool {
        self.clipboard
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

    /// Marks a controller-only guest (Phase 3 plan 03, P3).
    ///
    /// The session calls this when the viewer's hello asks for it. The
    /// permission table then allows the pad lifecycle and game input and
    /// nothing else, so a guest's taps never reach the desktop.
    pub const fn mark_controller_only(&mut self) {
        self.controller_only = true;
    }

    /// Whether this viewer joined as a controller-only guest.
    #[must_use]
    pub const fn controller_only(self) -> bool {
        self.controller_only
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
    known: Option<[u8; 32]>,
    prompter: &dyn HostPrompter,
) -> Option<ViewerAccess> {
    let mut access = ViewerAccess::new(policy.view_only, Instant::now());
    if policy.require_consent {
        let answer = match known {
            Some(key) => prompter.confirm_known(peer, key),
            None => prompter.confirm_viewer(peer),
        };
        match answer.await {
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
/// otherwise serves it. Test-only shorthand for [`admit_and_serve_with_continuity`].
#[cfg(test)]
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
    admit_and_serve_with_continuity(
        stream,
        peer,
        config,
        backends,
        has_slot,
        keys,
        force_view_only,
        files,
        control_delay,
        trust,
        trusted,
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

/// Rejects the viewer when over the limit or refused by the host user,
/// otherwise serves it with takeover and resume continuity.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(crate) async fn admit_and_serve_with_continuity<S>(
    mut stream: S,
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
    coordinator: Option<&Arc<SessionCoordinator>>,
    resume_tokens: Option<&Arc<ResumeTokenStore>>,
    session_info: Option<ActiveSessionInfo>,
    active_viewers: Option<&Arc<AtomicUsize>>,
    hello: Option<Hello>,
) -> Result<(), String>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // A caller that already read the hello (the one-off path, so its prompt can
    // name the role) hands it over instead of making the session read it again.
    let mut initial_hello = hello;
    let mut _acquired_slot: Option<ViewerSlot> = None;
    if !has_slot {
        if let (Some(coord), Some(info)) = (coordinator, session_info.as_ref()) {
            if let Some(current) = coord.current_holder() {
                let has_control = !force_view_only;
                let can_takeover = has_control && (info.is_owner || !current.is_owner);
                if can_takeover {
                    let (kind, payload) = match read_packet(&mut stream).await {
                        Ok(p) => p,
                        Err(e) => return Err(format!("read hello for takeover check: {e}")),
                    };
                    if kind == TYPE_HELLO {
                        if let Some(hello) = Hello::parse(&payload) {
                            if hello.is_takeover() {
                                tracing::info!(
                                    %peer,
                                    requester = %info.peer_name,
                                    holder = %current.peer_name,
                                    "initiating session takeover (Phase 2 D9 / SC3)"
                                );
                                if coord.try_takeover(&info.peer_name, info.is_owner).is_ok() {
                                    let slots = AdmissionPolicy::from_config(config).slots();
                                    let mut acquired_slot = None;
                                    for _ in 0..50 {
                                        tokio::time::sleep(Duration::from_millis(20)).await;
                                        if let Some(av) = active_viewers
                                            && let Some(s) = ViewerSlot::acquire(av, slots)
                                        {
                                            acquired_slot = Some(s);
                                            break;
                                        }
                                    }
                                    if let Some(s) = acquired_slot {
                                        _acquired_slot = Some(s);
                                        initial_hello = Some(hello);
                                    } else {
                                        return reject_busy(stream, peer).await;
                                    }
                                } else {
                                    return reject_busy(stream, peer).await;
                                }
                            } else {
                                tracing::info!(
                                    %peer,
                                    holder = %current.peer_name,
                                    "host in use; replying with in_use status"
                                );
                                let ack = oyna_protocol::hello_ack_in_use(&current.peer_name);
                                stream
                                    .write_all(&ack)
                                    .await
                                    .map_err(|e| format!("write in_use ack: {e}"))?;
                                stream
                                    .flush()
                                    .await
                                    .map_err(|e| format!("flush in_use ack: {e}"))?;
                                return Ok(());
                            }
                        } else {
                            return reject_busy(stream, peer).await;
                        }
                    } else {
                        return reject_busy(stream, peer).await;
                    }
                } else {
                    return reject_busy(stream, peer).await;
                }
            } else {
                return reject_busy(stream, peer).await;
            }
        } else {
            return reject_busy(stream, peer).await;
        }
    }

    let ask_each_time = trust.is_some_and(|t| t.ask_each_time);
    let policy = if trusted && !ask_each_time {
        AdmissionPolicy::for_trusted(config)
    } else if trusted {
        let mut policy = AdmissionPolicy::for_trusted(config);
        policy.require_consent = true;
        policy
    } else {
        AdmissionPolicy::from_config(config)
    };
    let known = trust.map(|t| t.peer_key);
    let Some(mut access) = authorize_viewer(peer, policy, known, &*backends.prompter).await else {
        return reject_with(stream, peer, ACK_STATUS_BUSY).await;
    };
    // A control delay is a visitor rule: an unpaired one-off visitor, or a
    // device paired "Just this once" (trusted, so no consent prompt, but still
    // a visitor).
    if !trusted || control_delay.is_some() {
        access.mark_one_off();
    }
    if force_view_only {
        access.force_view_only();
    }
    if files {
        access.grant_files();
    }
    if let Some(t) = trust
        && let Ok(guard) = t.runtime.trust().lock()
        && let Some(device) = guard.device(&t.peer_key)
        && !device
            .permissions
            .contains(oyna_core::Permissions::CLIPBOARD)
    {
        access.deny_clipboard();
    }
    // Live device-card pictures are for the person's own devices only.
    if trust.is_some_and(|t| !t.is_mine) {
        access.deny_thumbnails();
    }
    if let Some(delay) = control_delay {
        access.delay_control(delay);
    }
    session::serve_client_with_continuity(
        stream,
        peer,
        config,
        backends,
        access,
        keys,
        trust,
        coordinator,
        resume_tokens,
        session_info,
        initial_hello,
    )
    .await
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
