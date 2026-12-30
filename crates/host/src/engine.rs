//! The host engine: bind, advertise, accept, and dispatch each connection to
//! the admission path that fits it.
//!
//! The listener accepts through `oyna_device::HostAcceptor`, which works out
//! from the TLS ClientHello whether a connection is a trusted device, a
//! pairing, a one-off visitor or an old pinned-code client. The engine never
//! proxies: the accepted stream is served directly.

use std::fmt;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::time::{Duration, Instant, SystemTime};

use oyna_core::{Permissions, Platform};
use oyna_device::{Accepted, ApprovalHub, HostAcceptor};
use oyna_pairing::{AUTH_TIMEOUT, HostIdentity, accept_paired};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use crate::admission::{
    ONE_OFF_CONTROL_DELAY, ViewerAccess, ViewerSlot, admit_and_serve_with_continuity,
};
use crate::backend::{AdvertiseInfo, Backends};
use crate::prompter::OneOffDecision;
use crate::resume::ResumeTokenStore;
use crate::session::{self, MediaKeys, TrustSync};
use crate::streams::StreamSecrets;
use crate::takeover::{ActiveSessionInfo, SessionCoordinator};

/// Everything the engine needs from the command line that is not a backend.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
pub struct EngineConfig {
    /// Interface to bind.
    pub bind: String,
    /// Control port.
    pub port: u16,
    /// Highest frame rate a viewer may ask for.
    pub fps: u32,
    /// Highest bitrate a viewer may ask for, in kbps.
    pub bitrate_kbps: u32,
    /// Display index to capture; `0` is the primary display.
    pub monitor: usize,
    /// Concurrent viewers; each one runs its own capture and encode session.
    pub max_viewers: usize,
    /// Ask the person at this PC before each viewer is served.
    pub require_consent: bool,
    /// Every viewer is watch-only, whatever the consent prompt says.
    pub view_only: bool,
    /// No screen at this host: one-off requests go to the owner's other
    /// devices for a signed approval.
    pub headless: bool,
    /// Offer Opus audio when the encoder is available.
    pub opus: bool,
    /// Target audio bitrate in kbps.
    pub audio_bitrate_kbps: u32,
    /// Previous audio frames copied into each datagram (0-3).
    pub audio_redundancy: u8,
    /// Use the quality-oriented encoder preset.
    pub encode_quality: bool,
    /// Log injected input for diagnostics (`OYNA_LOG_INPUT=1` also enables it).
    pub log_input: bool,
    /// Legacy pinned TLS identity; old long-code viewers keep working while
    /// they update, and upgrade to a device identity on the next connection.
    pub pairing_key_file: Option<String>,
    /// Device identity and trust: viewers that paired by comparing codes.
    pub device: Option<Arc<HostAcceptor>>,
    /// Live approval delivery for a headless host.
    pub approvals: Option<Arc<ApprovalHub>>,
    /// Human-readable host name for mDNS and logs.
    pub instance_name: String,
    /// Platform tag for the mDNS TXT record (`windows`, `macos`).
    pub platform: String,
}

impl fmt::Debug for EngineConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EngineConfig")
            .field("bind", &self.bind)
            .field("port", &self.port)
            .field("fps", &self.fps)
            .field("bitrate_kbps", &self.bitrate_kbps)
            .field("monitor", &self.monitor)
            .field("max_viewers", &self.max_viewers)
            .field("require_consent", &self.require_consent)
            .field("view_only", &self.view_only)
            .field("headless", &self.headless)
            .field("opus", &self.opus)
            .field("audio_bitrate_kbps", &self.audio_bitrate_kbps)
            .field("audio_redundancy", &self.audio_redundancy)
            .field("encode_quality", &self.encode_quality)
            .field("log_input", &self.log_input)
            .field("pairing_key_file", &self.pairing_key_file)
            .field("device", &self.device.is_some())
            .field("approvals", &self.approvals.is_some())
            .field("instance_name", &self.instance_name)
            .field("platform", &self.platform)
            .finish()
    }
}

/// Runs until the listener fails, with a shutdown channel nobody holds.
///
/// # Errors
///
/// A message when the listener cannot bind or accept.
pub async fn run(config: EngineConfig, backends: Backends) -> Result<(), String> {
    let (_tx, rx) = watch::channel(false);
    run_with_shutdown(config, backends, rx).await
}

/// Runs the host until `shutdown_rx` becomes `true` or its owner goes away.
///
/// # Errors
///
/// A message when the listener cannot bind or accept.
pub async fn run_with_shutdown(
    config: EngineConfig,
    backends: Backends,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    tracing::info!(
        fps = config.fps,
        bitrate_kbps = config.bitrate_kbps,
        monitor = config.monitor,
        log_input = config.log_input,
        pairing = config.pairing_key_file.is_some(),
        max_viewers = config.max_viewers,
        require_consent = config.require_consent,
        view_only = config.view_only,
        "host arguments"
    );

    // Plan 18 SC4: restore any output mute state left over after a host crash.
    if let Some(audio_mute) = backends.audio_mute.as_ref()
        && let Err(error) = audio_mute.restore_leftover()
    {
        tracing::warn!(%error, "failed to restore leftover speaker mute state from previous run");
    }

    let listener = TcpListener::bind((config.bind.as_str(), config.port))
        .await
        .map_err(|error| format!("bind {}:{}: {error}", config.bind, config.port))?;

    let pairing = if let Some(path) = config.pairing_key_file.as_deref() {
        let identity = HostIdentity::load_or_create(Path::new(path))
            .map_err(|error| format!("pairing identity {path}: {error}"))?;
        tracing::info!(
            key_file = path,
            fingerprint = %hex_fingerprint(identity.fingerprint()),
            "pinned TLS 1.3 pairing enabled"
        );
        // Never log the code itself (plan 13 rule 8): it is a secret that lets
        // a client in, and the file is readable by the person who needs it.
        tracing::info!(
            pairing_code_file = path,
            "pairing code ready; read it from the file above"
        );
        Some(Arc::new(identity))
    } else {
        None
    };

    tracing::info!(
        addr = %listener.local_addr().map_or_default(|addr| addr.to_string()),
        platform = %config.platform,
        "OynaStream host listening"
    );
    if pairing.is_some() {
        tracing::info!(
            "pinned TLS mode: clients must paste the pairing code; OYN2 UDP is AES-GCM authenticated"
        );
    } else {
        tracing::info!(
            "legacy compatibility mode: select OYN2 UDP in the viewer for the lowest latency path"
        );
    }

    // Discovery carries no codec list. Probe hardware only during negotiation.
    let host_uuid = format!(
        "{}-{}",
        config.platform,
        config.instance_name.to_ascii_lowercase()
    );
    // Plan 14 A: the advertisement carries today's rotating rid, never the
    // advertising key. A host without an identity still advertises a neutral
    // platform word.
    let rid = config.device.as_ref().map(|device| {
        let key = device.runtime().advertising_key();
        key.rid_on(key.day(SystemTime::now()))
    });
    if let Some(advertiser) = &backends.advertiser {
        let info = AdvertiseInfo {
            instance_name: &config.instance_name,
            port: config.port,
            host_uuid: &host_uuid,
            platform: &config.platform,
            fps: config.fps,
            paired: pairing.is_some() || config.device.is_some(),
            rid,
        };
        match advertiser.register(&info) {
            Ok(()) => tracing::info!(port = config.port, "advertising _oyna._tcp over mDNS"),
            Err(error) => {
                tracing::warn!(%error, "mDNS advertising failed; connect by IP instead");
            }
        }
    }

    // Plan 09 M4: report each missing privacy grant once, before the first
    // viewer arrives. The probes are preflight reads, so a headless host never
    // puts a system prompt on screen; the app shell owns the prompting calls.
    report_missing_permissions(&backends);

    let coordinator = backends
        .coordinator
        .clone()
        .unwrap_or_else(|| Arc::new(SessionCoordinator::new()));
    let config = Arc::new(config);
    let backends = Arc::new(backends);
    let active_viewers = Arc::new(AtomicUsize::new(0));
    let resume_tokens = Arc::new(ResumeTokenStore::new());
    let result = loop {
        tokio::select! {
            accept_res = listener.accept() => {
                let (stream, peer) = match accept_res {
                    Ok(accepted) => accepted,
                    Err(error) => break Err(format!("accept: {error}")),
                };
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(?error, "stream.set_nodelay failed");
                }
                tracing::info!(%peer, "client connected");
                let connection_config = Arc::clone(&config);
                let connection_backends = Arc::clone(&backends);
                let connection_pairing = pairing.clone();
                let connection_active = Arc::clone(&active_viewers);
                let connection_coordinator = Arc::clone(&coordinator);
                let connection_resume_tokens = Arc::clone(&resume_tokens);
                tokio::spawn(async move {
                    let result = Box::pin(handle_connection(
                        stream,
                        peer,
                        &connection_config,
                        &connection_backends,
                        connection_pairing,
                        connection_active,
                        connection_coordinator,
                        connection_resume_tokens,
                    ))
                    .await;
                    if let Err(error) = result {
                        tracing::warn!(%peer, %error, "client session ended with error");
                    }
                    connection_backends.observer.session_ended(peer);
                    tracing::info!(%peer, "client disconnected");
                });
            }
            change = shutdown_rx.changed() => {
                // A closed watch channel stays ready forever. Stop instead of
                // spinning if the owner was dropped without an explicit stop.
                if change.is_err() || *shutdown_rx.borrow() {
                    tracing::info!("Host shutdown signal received; stopping listener");
                    break Ok(());
                }
            }
        }
    };
    if let Some(advertiser) = &backends.advertiser {
        advertiser.unregister();
    }
    // Plan 17 WK1: release every idle-sleep assertion before returning. Session
    // tasks may still be unwinding; `release_all` is idempotent and their late
    // `PowerHold` drops must not release again.
    if let Some(power) = &backends.power {
        power.release_all();
    }
    result
}

/// Tells the log and the shell about every grant the host is missing.
///
/// One `warn!` and one [`HostObserver::permission_problem`] per message, in the
/// order the platform reports them. A platform without probes does nothing.
///
/// [`HostObserver::permission_problem`]: crate::observer::HostObserver::permission_problem
pub(crate) fn report_missing_permissions(backends: &Backends) {
    let Some(missing) = backends.permissions.as_ref().map(|p| p.missing()) else {
        return;
    };
    for message in missing {
        tracing::warn!(%message, "missing permission");
        backends.observer.permission_problem(&message);
    }
}

/// A short, stable tag for a device in logs: `dev#a1b2c3`.
///
/// Plan 13 rule 8 / plan 14 C: a log may say which device connected, never its
/// name. Device names are personal ("Jordan's iPhone") and log files travel
/// in bug reports.
fn device_tag(public_key: &[u8]) -> String {
    // FNV-1a: this is a label, not a security boundary.
    let mut hash: u32 = 2_166_136_261;
    for byte in public_key {
        hash = (hash ^ u32::from(*byte)).wrapping_mul(16_777_619);
    }
    format!("dev#{:06x}", hash & 0x00ff_ffff)
}

fn hex_fingerprint(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

/// The three per-stream media keys plan 16 MD2 needs, or `None`.
///
/// All three must derive, because a session either advertises `multiDisplay`
/// and can seal every stream, or it does not advertise it. A derivation failure
/// is logged and the capability is left out; it is never half-offered.
fn per_stream_secrets(
    mut derive: impl FnMut(u8) -> Result<oyna_core::SessionKeys, oyna_device::DeviceError>,
) -> Option<StreamSecrets> {
    let mut secret = [[0u8; 32]; 3];
    let mut nonce = [[0u8; oyna_core::SESSION_NONCE_LEN]; 3];
    for stream_id in 1..=3u8 {
        let index = usize::from(stream_id - 1);
        match derive(stream_id) {
            Ok(keys) => {
                secret[index] = keys.media_secret;
                nonce[index] = keys.nonce;
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    stream = stream_id,
                    "per-stream media keys unavailable; multiDisplay is off for this session"
                );
                return None;
            }
        }
    }
    Some(StreamSecrets::new(secret, nonce))
}

/// Releases a one-time device's session hold when the session ends, however it
/// ends, so its reconnect grace starts and it is then forgotten.
struct OnceHold {
    runtime: Arc<oyna_device::DeviceRuntime>,
    key: [u8; 32],
}

impl Drop for OnceHold {
    fn drop(&mut self) {
        self.runtime.end_once(&self.key);
        tracing::info!(device = %device_tag(&self.key), "one-time session ended");
    }
}

/// Serves a device paired "Just this once".
///
/// Both people compared the code, so there is no further prompt, but the visit
/// follows the one-off visitor rules: control only after the ten-second wait,
/// no files or clipboard grant, no introductions or approvals, and an end when
/// the one-time trust runs out (at most an hour from the pairing).
#[allow(clippy::too_many_arguments)]
async fn serve_once_session(
    session: oyna_device::SessionAccepted,
    peer: SocketAddr,
    config: &Arc<EngineConfig>,
    backends: &Arc<Backends>,
    has_slot: bool,
    runtime: &Arc<oyna_device::DeviceRuntime>,
    coordinator: &Arc<SessionCoordinator>,
    resume_tokens: &Arc<ResumeTokenStore>,
    active_viewers: &Arc<AtomicUsize>,
) -> Result<(), String> {
    let key = session.peer.public_key;
    let Some(remaining) = runtime.begin_once(&key) else {
        return Err("the one-time pairing has ended".to_string());
    };
    let _hold = OnceHold {
        runtime: Arc::clone(runtime),
        key,
    };
    tracing::info!(
        %peer,
        device = %device_tag(&key),
        remaining_secs = remaining.as_secs(),
        "one-time device authenticated"
    );
    let session_info = ActiveSessionInfo {
        peer_name: session.peer.name.clone(),
        peer_key: key,
        is_owner: false,
    };
    let stream_secrets = per_stream_secrets(|stream_id| session.stream_keys(stream_id));
    tokio::time::timeout(
        remaining,
        admit_and_serve_with_continuity(
            session.stream,
            peer,
            config,
            backends,
            has_slot,
            MediaKeys {
                token: Some(&session.media_secret),
                nonce: Some(&session.media_nonce),
                streams: stream_secrets.as_ref(),
            },
            false,
            false,
            Some(ONE_OFF_CONTROL_DELAY),
            None,
            true,
            Some(coordinator),
            Some(resume_tokens),
            Some(session_info),
            Some(active_viewers),
            None,
        ),
    )
    .await
    .map_err(|_| "the one-time session reached its time limit".to_string())?
}

#[allow(clippy::too_many_arguments)]
async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    config: &Arc<EngineConfig>,
    backends: &Arc<Backends>,
    pairing: Option<Arc<HostIdentity>>,
    active_viewers: Arc<AtomicUsize>,
    coordinator: Arc<SessionCoordinator>,
    resume_tokens: Arc<ResumeTokenStore>,
) -> Result<(), String> {
    let slots = crate::admission::AdmissionPolicy::from_config(config).slots();

    if let Some(device) = config.device.clone() {
        return match device.accept(stream).await {
            Ok(Accepted::Session(session)) => {
                // Acquire the viewer slot only *after* TLS authentication
                // succeeds so an unauthenticated TCP connection stalling the
                // handshake or pairing flow cannot exhaust `max_viewers`.
                let slot = ViewerSlot::acquire(&active_viewers, slots);
                let permissions = session.peer.permissions;
                if !permissions.contains(Permissions::VIEW) {
                    tracing::warn!(%peer, device = %device_tag(&session.peer.public_key), "trusted device may not view this screen");
                    return Err("the device lacks the view permission".to_string());
                }
                let peer_key = session.peer.public_key;
                if device.runtime().is_once(&peer_key) {
                    return serve_once_session(
                        session,
                        peer,
                        config,
                        backends,
                        slot.is_some(),
                        device.runtime(),
                        &coordinator,
                        &resume_tokens,
                        &active_viewers,
                    )
                    .await;
                }
                tracing::info!(
                    %peer,
                    device = %device_tag(&session.peer.public_key),
                    ?permissions,
                    kind = ?session.peer.kind,
                    "trusted device authenticated"
                );
                let view_only = !permissions.contains(Permissions::CONTROL);
                // File sending is its own permission, and only a mutually
                // authenticated device session can ask for it. A device without
                // `control` is watch-only here, which also blocks files.
                let files = permissions.contains(Permissions::FILES);
                let is_mine = session.peer.is_mine();
                let ask_each_time = session.peer.is_saved() && session.peer.ask_each_time;
                let trust = TrustSync {
                    runtime: Arc::clone(device.runtime()),
                    peer_key: session.peer.public_key,
                    approvals: config.approvals.clone(),
                    is_mine,
                    ask_each_time,
                };
                let session_info = ActiveSessionInfo {
                    peer_name: session.peer.name.clone(),
                    peer_key: session.peer.public_key,
                    is_owner: is_mine,
                };
                // Plan 16 MD2: the extra display streams seal with keys from
                // this connection's exporter. Deriving them now, while the
                // TlsStream is still in hand, is why the engine can offer
                // `multiDisplay` only to sessions that can actually use it.
                let stream_secrets = per_stream_secrets(|stream_id| session.stream_keys(stream_id));
                admit_and_serve_with_continuity(
                    session.stream,
                    peer,
                    config,
                    backends,
                    slot.is_some(),
                    MediaKeys {
                        token: Some(&session.media_secret),
                        nonce: Some(&session.media_nonce),
                        streams: stream_secrets.as_ref(),
                    },
                    view_only,
                    files,
                    None,
                    Some(&trust),
                    true,
                    Some(&coordinator),
                    Some(&resume_tokens),
                    Some(session_info),
                    Some(&active_viewers),
                    None,
                )
                .await
            }
            Ok(Accepted::Legacy(legacy)) => {
                match &legacy.upgraded {
                    Some(device) => {
                        tracing::info!(%peer, device = %device_tag(&device.public_key), "pairing code client upgraded to a device identity");
                    }
                    None => {
                        tracing::info!(%peer, "paired client authenticated with the pairing code");
                    }
                }
                let session_info = legacy.upgraded.as_ref().map(|upgraded| {
                    let trusted = device
                        .runtime()
                        .trust()
                        .lock()
                        .ok()
                        .and_then(|t| t.device(&upgraded.public_key).cloned());
                    let is_owner = trusted
                        .as_ref()
                        .is_some_and(oyna_core::TrustedDevice::is_mine);
                    ActiveSessionInfo {
                        peer_name: upgraded.name.clone(),
                        peer_key: upgraded.public_key,
                        is_owner,
                    }
                });
                let slot = ViewerSlot::acquire(&active_viewers, slots);
                admit_and_serve_with_continuity(
                    legacy.stream,
                    peer,
                    config,
                    backends,
                    slot.is_some(),
                    MediaKeys {
                        token: Some(&legacy.token),
                        nonce: None,
                        // The legacy pinned channel has no per-stream key
                        // agreement on the viewer side, so this session never
                        // offers multiDisplay.
                        streams: None,
                    },
                    false,
                    false,
                    None,
                    None,
                    true,
                    Some(&coordinator),
                    Some(&resume_tokens),
                    session_info,
                    Some(&active_viewers),
                    None,
                )
                .await
            }
            Ok(Accepted::Paired(device)) => {
                tracing::info!(%peer, device = %device_tag(&device.public_key), "device paired");
                Ok(())
            }
            Ok(Accepted::Drop(incoming)) => {
                // Not a session: no viewer slot, no screen and no input, so a
                // photo can arrive while someone is watching.
                let Some(drops) = &backends.drops else {
                    return Err("this host does not take Drops".to_string());
                };
                drops
                    .serve(incoming.start, incoming.nearby, peer)
                    .await
                    .map_err(|error| format!("Drop: {error}"))
            }
            Ok(Accepted::OneOff(one)) => {
                tracing::info!(%peer, "one-off access request from an unknown device");
                // A one-off visitor's connection has an exporter too, so its
                // extra streams can be sealed the same way. It still needs
                // control to open one, and that is checked per request.
                let one_stream_secrets = per_stream_secrets(|stream_id| one.stream_keys(stream_id));
                // Phase 3 plan 03 (P3): read the hello before asking, so the
                // prompt can say what the visitor wants to do. The session then
                // takes this hello instead of reading a second one. Bound the
                // read with `AUTH_TIMEOUT` so a silent unauthenticated peer
                // cannot hold the task open indefinitely.
                let mut one = one;
                // `visitor_name` is what the visitor calls itself, if its
                // hello says. It is only shown as its own claim; nothing here
                // trusts it.
                let (hello, visitor_name) = match tokio::time::timeout(
                    AUTH_TIMEOUT,
                    crate::session::read_packet(&mut one.stream),
                )
                .await
                {
                    Ok(Ok((kind, payload))) if kind == oyna_protocol::TYPE_HELLO => (
                        oyna_protocol::Hello::parse(&payload),
                        oyna_protocol::hello_device_name(&payload),
                    ),
                    Ok(Ok((kind, _))) => {
                        return Err(format!("expected hello, got packet type {kind}"));
                    }
                    Ok(Err(error)) => return Err(format!("read hello: {error}")),
                    Err(_) => return Err("one-off hello timed out".to_string()),
                };
                let controller_only = hello.as_ref().is_some_and(|h| h.is_controller_only());
                let mut allow_control = false;
                let allowed = if config.headless {
                    let Some(hub) = config.approvals.clone() else {
                        return Err(
                            "a headless host needs a device store to request approval".to_string()
                        );
                    };
                    // The visitor's own name stays out of this request: an
                    // approval's name must pass the pairing name rule, and the
                    // approving phone shows it as a device name.
                    let description = if controller_only {
                        "An unpaired device that wants to join with a controller"
                    } else {
                        "An unpaired device"
                    };
                    let request = hub.request(one.peer_key, description, Platform::Unknown)?;
                    tracing::info!(
                        %peer,
                        "waiting up to two minutes for a trusted device to approve"
                    );
                    hub.wait(&request).await
                } else {
                    let decision = backends
                        .prompter
                        .ask_visitor(peer, visitor_name.clone(), controller_only)
                        .await;
                    match decision {
                        OneOffDecision::Deny => false,
                        OneOffDecision::ViewOnly => true,
                        OneOffDecision::Control => {
                            allow_control = true;
                            true
                        }
                    }
                };
                if !allowed {
                    return Err("the host person refused one-off access".to_string());
                }
                if config.headless {
                    // A headless approval is signed with the permissions the
                    // approving device chose; serve the same control the macOS
                    // host grants instead of always forcing view-only.
                    if let Some(device) = config.device.as_ref()
                        && let Ok(trust) = device.runtime().trust().lock()
                    {
                        allow_control = trust.allows(&one.peer_key, Permissions::CONTROL);
                    }
                }
                let guest_key = one.peer_key;
                let slot = ViewerSlot::acquire(&active_viewers, slots);
                let served = tokio::time::timeout(
                    Duration::from_hours(1),
                    admit_and_serve_with_continuity(
                        one.stream,
                        peer,
                        config,
                        backends,
                        slot.is_some(),
                        MediaKeys {
                            token: Some(&one.media_secret),
                            nonce: Some(&one.media_nonce),
                            streams: one_stream_secrets.as_ref(),
                        },
                        !allow_control,
                        // File sending for one-off visitors needs the per-transfer
                        // prompt at the Mac (plan 06, owner decision), which this
                        // build does not have yet: they are never offered files.
                        false,
                        allow_control.then_some(ONE_OFF_CONTROL_DELAY),
                        None,
                        false,
                        Some(&coordinator),
                        Some(&resume_tokens),
                        None,
                        Some(&active_viewers),
                        hello,
                    ),
                )
                .await;
                // Ask once the visit is over, not before it: the host person
                // has then seen what the visitor did, and a "no" costs nothing.
                // The visitor is stored with view and control only, never
                // clipboard or files (see `remember_one_off`).
                if !config.headless
                    && backends
                        .prompter
                        .ask_remember_visitor(peer, visitor_name.clone())
                        .await
                {
                    // The host person saw this name in both prompts and chose
                    // to keep the device, so it is saved under it; they can
                    // rename it like any other device.
                    let name = visitor_name
                        .clone()
                        .unwrap_or_else(|| format!("Guest at {}", peer.ip()));
                    if let Some(device) = config.device.as_ref() {
                        match device
                            .runtime()
                            .remember_one_off(guest_key, &name, Platform::Unknown)
                        {
                            Ok(event) => {
                                tracing::info!(?event, "remembered a one-off visitor");
                            }
                            Err(error) => {
                                tracing::warn!(%error, "could not remember the one-off visitor");
                            }
                        }
                    } else {
                        tracing::warn!("no device store to remember this visitor");
                    }
                }
                served.map_err(|_| "the one-off session reached its one-hour limit".to_string())?
            }
            Err(error) => Err(format!("device handshake: {error}")),
        };
    }

    if let Some(identity) = pairing {
        let acceptor = identity
            .pinned_only_acceptor()
            .map_err(|error| format!("TLS acceptor: {error}"))?;
        let stream = match tokio::time::timeout(
            AUTH_TIMEOUT,
            accept_paired(&acceptor, stream, identity.pairing_key()),
        )
        .await
        {
            Ok(Ok(stream)) => {
                tracing::info!(%peer, "paired client authenticated");
                stream
            }
            Ok(Err(error)) => return Err(format!("paired handshake: {error}")),
            Err(_) => return Err("paired handshake timed out".to_string()),
        };
        let slot = ViewerSlot::acquire(&active_viewers, slots);
        admit_and_serve_with_continuity(
            stream,
            peer,
            config,
            backends,
            slot.is_some(),
            MediaKeys {
                token: Some(identity.pairing_key().token()),
                nonce: None,
                // Pinned-code clients predate `multiDisplay`.
                streams: None,
            },
            false,
            false,
            None,
            None,
            true,
            Some(&coordinator),
            Some(&resume_tokens),
            None,
            Some(&active_viewers),
            None,
        )
        .await
    } else {
        let slot = ViewerSlot::acquire(&active_viewers, slots);
        admit_and_serve_with_continuity(
            stream,
            peer,
            config,
            backends,
            slot.is_some(),
            MediaKeys::default(),
            false,
            false,
            None,
            None,
            true,
            Some(&coordinator),
            Some(&resume_tokens),
            None,
            Some(&active_viewers),
            None,
        )
        .await
    }
}

/// Dials a remote viewer and serves this host's screen and audio to it (Phase 2 D1).
///
/// Where a host cannot accept inbound connections, it dials out to the viewer
/// over mutual TLS, authenticates with its device identity, and then reverses
/// roles: the host serves the stream on that connection.
pub async fn dial_and_serve(
    target: SocketAddr,
    config: Arc<EngineConfig>,
    backends: Arc<Backends>,
) -> Result<(), String> {
    let (_tx, rx) = watch::channel(false);
    dial_and_serve_with_shutdown(target, config, backends, rx).await
}

/// Runs [`dial_and_serve`] until `shutdown_rx` signals true.
pub async fn dial_and_serve_with_shutdown(
    target: SocketAddr,
    config: Arc<EngineConfig>,
    backends: Arc<Backends>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), String> {
    if *shutdown_rx.borrow() {
        return Ok(());
    }

    // Plan 18 SC4: restore any output mute state left over after a host crash.
    if let Some(audio_mute) = backends.audio_mute.as_ref()
        && let Err(error) = audio_mute.restore_leftover()
    {
        tracing::warn!(%error, "failed to restore leftover speaker mute state from previous run");
    }

    let stream = tokio::select! {
        res = TcpStream::connect(target) => res.map_err(|e| format!("dial {target}: {e}"))?,
        () = async {
            while shutdown_rx.changed().await.is_ok() {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        } => return Ok(()),
    };
    if let Err(e) = stream.set_nodelay(true) {
        tracing::debug!(?e, "stream.set_nodelay failed");
    }

    let device = config
        .device
        .clone()
        .ok_or_else(|| "device identity required for casting".to_string())?;

    let (tls, secrets) = tokio::select! {
        res = oyna_device::connect_session(stream, device.runtime()) => {
            res.map_err(|e| format!("TLS connect session to {target}: {e}"))?
        }
        () = async {
            while shutdown_rx.changed().await.is_ok() {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        } => return Ok(()),
    };

    let peer_device = device
        .runtime()
        .trust()
        .lock()
        .map_err(|e| format!("trust store poisoned: {e}"))?
        .device(&secrets.host_key)
        .cloned();
    let permissions = peer_device
        .as_ref()
        .map_or(Permissions::NONE, |d| d.permissions);
    let is_mine = peer_device
        .as_ref()
        .is_some_and(oyna_core::TrustedDevice::is_mine);

    if !permissions.contains(Permissions::VIEW) {
        return Err(format!("peer is not authorized for viewing: {target}"));
    }

    tracing::info!(%target, "dial-and-serve mutual TLS established; serving stream");

    let trust = TrustSync {
        runtime: Arc::clone(device.runtime()),
        peer_key: secrets.host_key,
        approvals: config.approvals.clone(),
        is_mine,
        ask_each_time: false,
    };

    let keys = MediaKeys {
        token: Some(&secrets.media_secret),
        nonce: Some(&secrets.media_nonce),
        streams: None,
    };

    let allow_control = !config.view_only && permissions.contains(Permissions::CONTROL);
    let mut access = ViewerAccess::new(!allow_control, Instant::now());
    if permissions.contains(Permissions::FILES) {
        access.grant_files();
    }
    if !permissions.contains(Permissions::CLIPBOARD) {
        access.deny_clipboard();
    }
    if !is_mine {
        access.deny_thumbnails();
    }

    tokio::select! {
        res = session::serve_client(tls, target, &config, &backends, access, keys, Some(&trust)) => {
            res
        }
        () = async {
            while shutdown_rx.changed().await.is_ok() {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
        } => {
            tracing::info!(%target, "dial-and-serve terminated by shutdown signal");
            Ok(())
        }
    }
}
