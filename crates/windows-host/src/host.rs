//! OrchardStream Windows host. Each viewer gets its own capture and NVENC
//! session, up to `--max-viewers`.
//!
//! WGC captures the primary monitor as BGRA8, NVENC encodes H.264 Annex-B,
//! and the shared OPV2 Rust sender transports FEC-protected UDP datagrams. The
//! same TCP connection carries input, control, NACKs, receiver reports, ping,
//! and timing samples.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use orchardpane_bonjour_discovery::HostAdvertiser;
use orchardpane_input_injector::{GuestPermission, InputInjector};
use orchardpane_pairing::{
    AUTH_TIMEOUT, HostIdentity, PairingPolicy, PinPolicy, PinTracker, PinUpdate, ServerAuth,
    accept_pairing,
};
use orchardpane_transport::codec::{self, ClientRequest, CodecSet};
use orchardpane_transport::latency::{
    AtomicLatencyWindow, LatencySnapshot, Sampler, Stage, StagePercentiles,
};
use orchardpane_transport::{
    MAX_DATAGRAM_SIZE, NackRequest, ReceiverReport, SenderConfig, ThreadedSender, UPLINK_NACK,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};

use crate::audio::{AudioCapture, AudioOutput};
use crate::av1;
use crate::capture::{
    CaptureFlags, FrameSink, FrameStages, WindowsCapture, WindowsCaptureControl, host_monotonic_us,
    probe_hardware_encoders,
};
use crate::consent;
use crate::error::HostError;
use crate::protocol::AudioMode;
use crate::protocol::{
    self, ACK_STATUS_BUSY, CONTROL_AUDIO, CONTROL_CLIPBOARD_READ, CONTROL_REQUEST_CAPABILITIES,
    CONTROL_REQUEST_KEYFRAME, CONTROL_SET_BITRATE, CONTROL_SET_FPS, ControlEvent, FeedbackEvent,
    GamepadEvent, Hello, KeyEvent, MouseEvent, NackEvent, TYPE_CLIPBOARD, TYPE_CONTROL,
    TYPE_FEEDBACK, TYPE_GAMEPAD, TYPE_HELLO, TYPE_KEY, TYPE_MOUSE, TYPE_NACK, TYPE_PING,
};

#[derive(Debug, Clone)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent configuration switches are clearer as booleans"
)] // independent command-line switches
pub struct HostArgs {
    pub bind: String,
    pub port: u16,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: usize,
    pub log_input: bool,
    pub pairing_key_file: Option<String>,
    pub pairing_pin: Option<String>,
    /// Accept OPA1 PIN pairing as well as OPA2. Default on until WS-03b.
    pub allow_legacy_pairing: bool,
    /// Caller-owned tracker so the Tauri shell can rotate the PIN on demand.
    /// `None` creates one from `pairing_pin` inside the host.
    pub pin_tracker: Option<Arc<AsyncMutex<PinTracker>>>,
    /// Latest PIN state for the owning UI. A watch channel is intentional:
    /// only the newest value matters, and a slow UI must never queue stale
    /// PINs or block the pairing path.
    pub pin_updates: Option<watch::Sender<PinUpdate>>,
    /// Offer Opus audio when the encoder is available (`--no-opus` clears it).
    pub opus: bool,
    /// Target audio bitrate in kbps (default 192).
    pub audio_bitrate_kbps: u32,
    /// Number of previous audio frames copied into each datagram (0-3, default 0).
    pub audio_redundancy: u8,
    /// Use P6 + high-quality tuning and VBR instead of latency-first P3 + CBR.
    pub encode_quality: bool,
    /// Concurrent viewers. Each one runs its own capture and NVENC session, so
    /// this is bounded by GPU encoder sessions as well as bandwidth.
    pub max_viewers: usize,
    /// Ask the person at this PC before each viewer is served.
    pub require_consent: bool,
    /// Every viewer is watch-only, whatever the consent prompt says.
    pub view_only: bool,
    /// Trace one frame in this many, and emit one host latency window per
    /// second. 0 is treated as 1; the default is one in 60.
    pub latency_sample: u32,
}

impl Default for HostArgs {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".to_string(),
            port: 5901,
            fps: 120,
            bitrate_kbps: 80_000,
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            pairing_pin: None,
            allow_legacy_pairing: true,
            pin_tracker: None,
            pin_updates: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: false,
            latency_sample: 60,
        }
    }
}

/// How long a new TCP connection may take to send its hello. Without this,
/// four silent sockets hold every viewer slot forever (RUST-10).
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Clients that use TCP send a ping or receiver report about once a second.
/// Allow fifteen missed keepalives before treating the socket as dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);

static HOST_CODECS: OnceLock<CodecSet> = OnceLock::new();

/// Per-client token store for v2-enrolled clients.
///
/// The token is stored as lowercase hex, keyed by the client installation id.
/// The file sits beside the host identity and is restricted to the owner.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct TokenStore {
    clients: HashMap<String, String>,
}

impl TokenStore {
    fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(contents) => serde_json::from_str(&contents).unwrap_or_else(|error| {
                tracing::warn!(%error, path = %path.display(), "ignoring malformed pairing token store");
                Self::default()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "failed to read pairing token store");
                Self::default()
            }
        }
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, json)?;
        restrict_token_file(path);
        Ok(())
    }

    fn insert(&mut self, client_id: &str, token: &[u8; 32]) {
        self.clients.insert(client_id.to_string(), hex(token));
    }

    fn tokens(&self) -> Vec<[u8; 32]> {
        self.clients
            .values()
            .filter_map(|encoded| decode_hex(encoded))
            .collect()
    }
}

fn restrict_token_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(error) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(%error, path = %path.display(), "failed to restrict pairing token store");
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_hex(encoded: &str) -> Option<[u8; 32]> {
    if encoded.len() != 64 {
        return None;
    }
    let mut token = [0u8; 32];
    for (index, chunk) in encoded.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let high = hex_digit(chunk[0])?;
        let low = hex_digit(chunk[1])?;
        token[index] = (high << 4) | low;
    }
    Some(token)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn token_store_path(identity_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.clients.json", identity_path.display()))
}

fn default_identity_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("orchardpane").join("host-identity.key")
}

async fn load_identity(path: PathBuf) -> Result<HostIdentity, String> {
    let display = path.display().to_string();
    tokio::task::spawn_blocking(move || HostIdentity::load_or_create(&path))
        .await
        .map_err(|error| format!("pairing identity task: {error}"))?
        .map_err(|error| format!("pairing identity {display}: {error}"))
}

async fn load_token_store(path: PathBuf) -> TokenStore {
    tokio::task::spawn_blocking(move || TokenStore::load(&path))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "pairing token store task failed");
            TokenStore::default()
        })
}

/// Pairing state shared by every viewer connection.
struct PairingConfig {
    identity: Arc<HostIdentity>,
    /// Present in PIN mode. A v2-enrolled client reconnects with its stored token,
    /// so this is paired with `tokens` in [`ServerAuth::PinOrTokens`].
    pin: Option<Arc<AsyncMutex<PinTracker>>>,
    tokens: Arc<AsyncMutex<TokenStore>>,
    token_store_path: PathBuf,
    /// The OPA1 token from the host's pairing code file, when one exists.
    primary_token: Option<[u8; 32]>,
    allow_legacy_pairing: bool,
    pin_updates: Option<watch::Sender<PinUpdate>>,
}

/// Pushes the latest PIN state to the owning UI. A watch channel keeps only the
/// newest value, so a slow receiver cannot queue stale PINs or block pairing.
fn send_pin_update(config: &PairingConfig, tracker: &PinTracker) {
    if let Some(channel) = &config.pin_updates {
        let _previous = channel.send_replace(tracker.update());
    }
}

/// Codecs this GPU can hardware-encode, probed once through NVENC.
fn host_codecs() -> CodecSet {
    *HOST_CODECS.get_or_init(probe_hardware_encoders)
}

pub async fn run(args: HostArgs) -> Result<(), HostError> {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    run_with_shutdown(args, rx).await
}

pub async fn run_with_shutdown(
    args: HostArgs,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), HostError> {
    tracing::info!(
        fps = args.fps,
        bitrate_kbps = args.bitrate_kbps,
        monitor = args.monitor,
        log_input = args.log_input,
        pairing = args.pairing_key_file.is_some(),
        max_viewers = args.max_viewers,
        require_consent = args.require_consent,
        view_only = args.view_only,
        "host arguments"
    );
    let listener = TcpListener::bind((args.bind.as_str(), args.port))
        .await
        .map_err(|error| format!("bind {}:{}: {error}", args.bind, args.port))?;

    let pairing = if let Some(pin) = args.pairing_pin.as_deref() {
        let key_file = args
            .pairing_key_file
            .as_deref()
            .map_or_else(default_identity_path, PathBuf::from);
        let identity = load_identity(key_file.clone()).await?;
        let tracker = match args.pin_tracker.clone() {
            Some(tracker) => tracker,
            _ => Arc::new(AsyncMutex::new(
                PinTracker::from_pin(pin, PinPolicy::default())
                    .map_err(|error| format!("PIN: {error}"))?,
            )),
        };
        let store_path = token_store_path(&key_file);
        let store = load_token_store(store_path.clone()).await;
        tracing::info!(
            fingerprint = %hex_fingerprint(identity.fingerprint()),
            allow_legacy_pairing = args.allow_legacy_pairing,
            "6-digit PIN pairing enabled for OrchardStream"
        );
        let config = Arc::new(PairingConfig {
            identity: Arc::new(identity),
            pin: Some(tracker.clone()),
            tokens: Arc::new(AsyncMutex::new(store)),
            token_store_path: store_path,
            primary_token: None,
            allow_legacy_pairing: args.allow_legacy_pairing,
            pin_updates: args.pin_updates.clone(),
        });
        {
            let tracker_guard = tracker.lock().await;
            send_pin_update(&config, &tracker_guard);
        }
        Some(config)
    } else if let Some(path) = args.pairing_key_file.as_deref() {
        let key_file = PathBuf::from(path);
        let identity = load_identity(key_file.clone()).await?;
        let store_path = token_store_path(&key_file);
        let store = load_token_store(store_path.clone()).await;
        tracing::info!(
            key_file = path,
            fingerprint = %hex_fingerprint(identity.fingerprint()),
            "pinned TLS 1.3 pairing enabled"
        );
        if let Ok(code) = std::fs::read_to_string(path) {
            tracing::info!(pairing_code = %code.trim(), "pairing code for clients");
        }
        let primary_token = *identity.pairing_key().token();
        Some(Arc::new(PairingConfig {
            identity: Arc::new(identity),
            pin: None,
            tokens: Arc::new(AsyncMutex::new(store)),
            token_store_path: store_path,
            primary_token: Some(primary_token),
            allow_legacy_pairing: args.allow_legacy_pairing,
            pin_updates: args.pin_updates.clone(),
        }))
    } else {
        None
    };

    tracing::info!(addr = %listener.local_addr().map(|addr| addr.to_string()).unwrap_or_default(), "OrchardStream Windows NVENC host listening");
    if pairing.is_some() {
        tracing::info!(
            "pinned TLS mode: clients must paste the pairing code; OPV2 UDP is AES-GCM authenticated"
        );
    } else {
        tracing::info!(
            "legacy compatibility mode: select OPV2 UDP in the viewer for the lowest latency path"
        );
    }

    // Probe before advertising so the mDNS record reflects the real encoders.
    let advertised_codecs = host_codecs().txt_list();

    let instance_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string());
    let host_uuid = format!("windows-{}", instance_name.to_ascii_lowercase());
    let _advertiser = match HostAdvertiser::register_orchard(
        &instance_name,
        args.port,
        &host_uuid,
        "windows",
        &advertised_codecs,
        args.fps,
        pairing.is_some(),
    ) {
        Ok(advertiser) => {
            tracing::info!(%instance_name, port = args.port, "advertising _orchardpane._tcp over mDNS");
            Some(advertiser)
        }
        Err(error) => {
            tracing::warn!(%error, "mDNS advertising failed; connect by IP instead");
            None
        }
    };

    let active_viewers = Arc::new(AtomicUsize::new(0));
    let pin_tracker = pairing.as_ref().and_then(|config| config.pin.clone());
    let mut pin_tick = tokio::time::interval(Duration::from_secs(1));
    pin_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            accept_res = listener.accept() => {
                let (stream, peer) = accept_res.map_err(|error| format!("accept: {error}"))?;
                if let Err(error) = stream.set_nodelay(true) {
                    tracing::debug!(?error, "stream.set_nodelay failed");
                }
                tracing::info!(%peer, "client connected");
                let connection_args = args.clone();
                let connection_pairing = pairing.clone();
                let connection_active = Arc::clone(&active_viewers);
                tokio::spawn(async move {
                    let result = handle_connection(
                        stream,
                        peer,
                        connection_args,
                        connection_pairing,
                        connection_active,
                    )
                    .await;
                    if let Err(error) = result {
                        tracing::warn!(%peer, %error, "client session ended with error");
                    }
                    tracing::info!(%peer, "client disconnected");
                });
            }
            change = shutdown_rx.changed() => {
                if change.is_ok() && *shutdown_rx.borrow() {
                    tracing::info!("Host shutdown signal received; stopping listener");
                    break;
                }
            }
            _ = pin_tick.tick(), if pin_tracker.is_some() => {
                if let (Some(pin), Some(config)) = (pin_tracker.as_ref(), pairing.as_ref()) {
                    let mut tracker = pin.lock().await;
                    if tracker.expire_if_needed() {
                        send_pin_update(config, &tracker);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Owns one viewer slot and releases it on every exit path.
struct ViewerSlot(Arc<AtomicUsize>);

impl ViewerSlot {
    /// Takes a slot unless `max` viewers are already being served.
    fn acquire(active: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        // `fetch_update` is deprecated on toolchains that have `try_update`,
        // and `try_update` is too new for the workspace MSRV. A CAS loop is
        // stable everywhere and keeps the same "increment only below max"
        // semantics.
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= max {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self(Arc::clone(active))),
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for ViewerSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// What the viewer may do once served.
#[derive(Debug, Clone, Copy)]
struct ViewerAccess {
    view_only: bool,
}

/// Applies `--view-only` and the optional consent prompt. `None` refuses.
async fn authorize_viewer(peer: SocketAddr, args: &HostArgs) -> Option<ViewerAccess> {
    let mut access = ViewerAccess {
        view_only: args.view_only,
    };
    if args.require_consent {
        let decision = tokio::task::spawn_blocking(move || consent::ask(peer))
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "consent prompt task failed; refusing viewer");
                consent::Decision::Deny
            });
        match decision {
            consent::Decision::Deny => {
                tracing::warn!(%peer, "host user refused the viewer");
                return None;
            }
            consent::Decision::ViewOnly => access.view_only = true,
            consent::Decision::Control => {}
        }
    }
    Some(access)
}

async fn handle_connection(
    stream: TcpStream,
    peer: SocketAddr,
    args: HostArgs,
    pairing: Option<Arc<PairingConfig>>,
    active_viewers: Arc<AtomicUsize>,
) -> Result<(), HostError> {
    // Reserve a slot before the TLS/hello exchange so clients beyond the cap
    // cannot race the others into the capture/encoder setup.
    let slot = ViewerSlot::acquire(&active_viewers, args.max_viewers.max(1));

    if let Some(config) = pairing {
        let acceptor = config
            .identity
            .acceptor()
            .map_err(|error| format!("TLS acceptor: {error}"))?;
        let mut tls = match tokio::time::timeout(AUTH_TIMEOUT, acceptor.accept(stream)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => return Err(HostError::Pairing(format!("TLS accept: {error}"))),
            Err(_) => return Err(HostError::Timeout("TLS accept")),
        };

        let mut pin_guard = match &config.pin {
            Some(pin) => Some(pin.lock().await),
            None => None,
        };
        let stored = config.tokens.lock().await.tokens();
        let mut token_snapshot = stored.clone();
        if pin_guard.is_none()
            && let Some(primary) = config.primary_token
        {
            token_snapshot.push(primary);
        }
        let policy = PairingPolicy {
            allow_legacy_pairing: config.allow_legacy_pairing,
            ..PairingPolicy::default()
        };
        let peer_text = peer.to_string();
        let result = {
            let auth = match pin_guard.as_mut() {
                Some(tracker) => ServerAuth::PinOrTokens {
                    pin: tracker,
                    tokens: &stored,
                },
                None => ServerAuth::Tokens(&token_snapshot),
            };
            tokio::time::timeout(
                AUTH_TIMEOUT,
                accept_pairing(
                    &mut tls,
                    auth,
                    config.identity.fingerprint(),
                    &policy,
                    &peer_text,
                ),
            )
            .await
        };
        let paired = match result {
            Ok(Ok(paired)) => paired,
            Ok(Err(error)) => {
                if let Some(tracker) = pin_guard.as_ref() {
                    send_pin_update(&config, tracker);
                    tracing::info!(
                        remaining = tracker.attempts_remaining(),
                        %error,
                        "pairing PIN state after a failed attempt"
                    );
                }
                return Err(HostError::Pairing(error.to_string()));
            }
            Err(_) => return Err(HostError::Timeout("paired handshake")),
        };
        if let Some(tracker) = pin_guard.as_mut() {
            // A successful pairing consumes the PIN. Keep the host usable by
            // rotating immediately and telling the UI.
            tracker.regenerate();
            send_pin_update(&config, tracker);
        }
        tracing::info!(%peer, protocol = ?paired.protocol(), "paired client authenticated");
        drop(pin_guard);

        if let Some(client_id) = paired.client_id() {
            let token = *paired.token();
            let mut store = config.tokens.lock().await;
            store.insert(client_id, &token);
            let snapshot = store.clone();
            drop(store);
            let path = config.token_store_path.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || snapshot.save(&path)).await {
                tracing::warn!(%error, "failed to save the pairing token store");
            }
        }
        let media_token = *paired.token();
        admit_and_serve(tls, peer, &args, slot.is_some(), Some(&media_token)).await
    } else {
        admit_and_serve(stream, peer, &args, slot.is_some(), None).await
    }
}

/// Rejects the viewer when over the limit or refused by the host user,
/// otherwise serves it. The caller keeps the viewer slot until this returns.
async fn admit_and_serve<S>(
    stream: S,
    peer: SocketAddr,
    args: &HostArgs,
    has_slot: bool,
    media_token: Option<&[u8; 32]>,
) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    if !has_slot {
        return reject_busy(stream, peer).await;
    }
    let Some(access) = authorize_viewer(peer, args).await else {
        return reject_with(stream, peer, ACK_STATUS_BUSY).await;
    };
    serve_client(stream, peer, args, access, media_token).await
}

/// Reads the new client's hello and answers with the protocol's busy status
/// instead of leaving the TCP connection queued behind the active session.
async fn reject_busy<S>(stream: S, peer: SocketAddr) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tracing::warn!(%peer, "host is at its viewer limit; rejecting client");
    reject_with(stream, peer, ACK_STATUS_BUSY).await
}

/// Answers the hello with `status`. A viewer the host user declined also gets
/// the busy status: no dedicated refusal code exists that old clients parse.
async fn reject_with<S>(mut stream: S, peer: SocketAddr, status: u8) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (kind, payload) =
        tokio::time::timeout(Duration::from_secs(5), protocol::read_packet(&mut stream))
            .await
            .map_err(|_| "busy handshake timed out".to_string())?
            .map_err(|error| format!("read hello: {error}"))?;
    if kind != TYPE_HELLO {
        return Err(HostError::Protocol(format!(
            "expected hello, got packet type {kind}"
        )));
    }
    let hello =
        Hello::parse(&payload).ok_or_else(|| HostError::Protocol("malformed hello".to_string()))?;
    tracing::debug!(%peer, codec = hello.codec, status, "rejecting client");
    let ack = protocol::hello_ack(status, hello.codec, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0);
    stream
        .write_all(&ack)
        .await
        .map_err(|error| HostError::Message(format!("write busy ack: {error}")))?;
    stream
        .flush()
        .await
        .map_err(|error| HostError::Message(format!("flush busy ack: {error}")))
}

fn hex_fingerprint(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

type ParameterSetCache = HashMap<(u8, u8), Vec<u8>>;

struct MediaSink {
    sender: Option<Arc<ThreadedSender>>,
    write_tx: mpsc::Sender<Vec<u8>>,
    last_timing_us: AtomicU64,
    /// Armed only after the hello ACK is queued. Capture can start before the
    /// TCP writer flushes, so a timing packet must be blocked here rather than
    /// relying on the channel race.
    ready: AtomicBool,
    codec: u8,
    /// Shared with [`CaptureFlags`]. A sender-side frame drop leaves a hole in
    /// the reference chain; ask NVENC for an IDR on the next frame so every
    /// codec recovers, even when AV1 hides the damage from the decoder.
    force_keyframe: Arc<AtomicBool>,
    last_dropped_frames: AtomicU64,
    /// Per session: concurrent viewers can run at different sizes, so their
    /// SPS/PPS/VPS and sequence headers must never be shared.
    parameter_sets: Mutex<ParameterSetCache>,
    /// Every frame updates these lock-free histograms; they rotate once per
    /// second so the per-frame cost stays one atomic increment per stage.
    latency_window: AtomicLatencyWindow,
    latency_last_rotate_us: AtomicU64,
    latency_snapshot: Mutex<LatencySnapshot>,
    /// Decides which frames get the (allocating) tracing event.
    latency_sampler: Sampler,
}

impl MediaSink {
    fn note_sender_drops(&self) {
        let Some(sender) = &self.sender else {
            return;
        };
        let dropped = sender.stats().dropped_frames;
        let previous = self.last_dropped_frames.swap(dropped, Ordering::Relaxed);
        if dropped > previous {
            self.force_keyframe.store(true, Ordering::Relaxed);
        }
    }

    /// Rotates the one-second host window and logs its percentiles.
    fn maybe_rotate_latency_window(&self, send_host_us: u64) {
        let last = self.latency_last_rotate_us.load(Ordering::Relaxed);
        if last != 0 && send_host_us.saturating_sub(last) < 1_000_000 {
            return;
        }
        if self
            .latency_last_rotate_us
            .compare_exchange(last, send_host_us, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let snapshot = self.latency_window.take_snapshot(1_000);
        let capture = snapshot.stage(Stage::Capture);
        let encode = snapshot.stage(Stage::Encode);
        let send = snapshot.stage(Stage::Send);
        // One line per second, not per frame: the overlay reads the same
        // percentiles from the timing packet's window block.
        tracing::info!(
            target: "orchardpane::latency",
            capture_p50_us = capture.p50_us,
            capture_p95_us = capture.p95_us,
            capture_p99_us = capture.p99_us,
            encode_p50_us = encode.p50_us,
            encode_p95_us = encode.p95_us,
            encode_p99_us = encode.p99_us,
            send_p50_us = send.p50_us,
            send_p95_us = send.p95_us,
            send_p99_us = send.p99_us,
            samples = capture.samples,
            "host latency window"
        );
        if let Ok(mut slot) = self.latency_snapshot.lock() {
            *slot = snapshot;
        }
    }
}

impl FrameSink for MediaSink {
    fn deliver(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
    ) {
        self.deliver_timed(
            data,
            keyframe,
            pts_us,
            capture_host_us,
            send_host_us,
            FrameStages::default(),
        );
    }

    fn deliver_timed(
        &self,
        data: &[u8],
        keyframe: bool,
        pts_us: u64,
        capture_host_us: u64,
        send_host_us: u64,
        stages: FrameStages,
    ) {
        let queued_at = Instant::now();
        let augmented = ensure_parameter_sets(&self.parameter_sets, data, keyframe, self.codec);
        let data = augmented.as_deref().unwrap_or(data);
        let pts_u32 = u32::try_from(pts_us).unwrap_or(0);
        if let Some(sender) = &self.sender {
            self.note_sender_drops();
            if let Err(error) = sender.send_frame(data, pts_u32, keyframe) {
                tracing::debug!(?error, "OPV2 sender queue rejected a frame");
            }
            self.note_sender_drops();
        } else if let Err(error) = self
            .write_tx
            .try_send(protocol::video_packet(pts_us, keyframe, data))
        {
            tracing::debug!(?error, "TCP video queue rejected a frame");
        }
        let send_us = u32::try_from(queued_at.elapsed().as_micros()).unwrap_or(u32::MAX);

        self.latency_window
            .record(Stage::Capture, stages.capture_us);
        self.latency_window.record(Stage::Encode, stages.encode_us);
        self.latency_window.record(Stage::Send, send_us);
        if self.latency_sampler.should_sample() {
            tracing::debug!(
                target: "orchardpane::latency",
                pts_us,
                capture_us = stages.capture_us,
                encode_us = stages.encode_us,
                send_us,
                "host frame stages"
            );
        }
        self.maybe_rotate_latency_window(send_host_us);

        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let last = self.last_timing_us.load(Ordering::Relaxed);
        if (last == 0 || send_host_us.saturating_sub(last) >= 500_000)
            && self
                .last_timing_us
                .compare_exchange(last, send_host_us, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let capture_to_send_us =
                u32::try_from(send_host_us.saturating_sub(capture_host_us)).unwrap_or(u32::MAX);
            let window = self
                .latency_snapshot
                .lock()
                .map(|snapshot| *snapshot)
                .unwrap_or_default();
            let report = protocol::TimingReport {
                capture_us: stages.capture_us,
                encode_us: stages.encode_us,
                send_us,
                window_percentiles: window_percentiles(&window),
                window_samples: window_samples(&window),
            };
            if let Err(error) = self.write_tx.try_send(protocol::timing_packet_with_stages(
                pts_u32,
                capture_host_us,
                send_host_us,
                capture_to_send_us,
                &report,
            )) {
                tracing::debug!(?error, "write_tx.try_send failed");
            }
        }
    }
}

/// `[capture, encode, send]` × `[p50, p95, p99]` for the timing packet.
fn window_percentiles(window: &LatencySnapshot) -> [[u32; 3]; 3] {
    let stage = |stage: Stage| -> [u32; 3] {
        let values: StagePercentiles = window.stage(stage);
        [values.p50_us, values.p95_us, values.p99_us]
    };
    [
        stage(Stage::Capture),
        stage(Stage::Encode),
        stage(Stage::Send),
    ]
}

fn window_samples(window: &LatencySnapshot) -> u32 {
    u32::try_from(window.stage(Stage::Capture).samples).unwrap_or(u32::MAX)
}

async fn serve_client<S>(
    stream: S,
    peer: SocketAddr,
    args: &HostArgs,
    access: ViewerAccess,
    media_token: Option<&[u8; 32]>,
) -> Result<(), HostError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let local_client = peer.ip().is_loopback()
        || orchardpane_bonjour_discovery::get_local_ip_set().contains(&peer.ip());
    if local_client {
        tracing::warn!(
            %peer,
            "local loopback client: relative mouse injection is disabled to prevent cursor feedback"
        );
    }
    let (mut read_half, mut write_half) = tokio::io::split(stream);
    let (packet_tx, mut packet_rx) = mpsc::channel::<Vec<u8>>(64);
    // Audio has its own queue and the writer polls it first. A video or
    // control burst must not sit in front of a 20 ms audio buffer on TCP.
    let (audio_tx, mut audio_rx) = mpsc::channel::<Vec<u8>>(64);
    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                Some(packet) = audio_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                Some(packet) = packet_rx.recv() => {
                    if write_half.write_all(&packet).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    let hello_read =
        tokio::time::timeout(HELLO_TIMEOUT, protocol::read_packet(&mut read_half)).await;
    let (kind, payload) = if let Ok(packet) = hello_read {
        packet.map_err(|error| HostError::Protocol(format!("read hello: {error}")))?
    } else {
        tracing::warn!(%peer, "client did not send a hello in time; dropping the connection");
        return Err(HostError::Timeout("read hello"));
    };
    if kind != TYPE_HELLO {
        return Err(HostError::Protocol(format!(
            "expected hello, got packet type {kind}"
        )));
    }
    let hello =
        Hello::parse(&payload).ok_or_else(|| HostError::Protocol("malformed hello".to_string()))?;
    tracing::info!(
        version = hello.version,
        codec = hello.codec,
        flags = hello.flags,
        requested_width = hello.width,
        requested_height = hello.height,
        requested_fps = hello.fps,
        bitrate_kbps = hello.bitrate_kbps,
        quality = hello.quality,
        udp = hello.use_udp(),
        "client hello"
    );
    if hello.version != 1 {
        send_ack(&packet_tx, 3, 1, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0).await;
        return Err(HostError::Protocol(format!(
            "unsupported protocol version {}",
            hello.version
        )));
    }
    let chosen = codec::select(
        ClientRequest {
            desired_wire: hello.codec,
            mask: hello.codec_mask,
        },
        host_codecs(),
    );
    let Some(chosen) = chosen else {
        send_ack(&packet_tx, 2, 1, 0, 0, 0, 0, 0.0, 0.0, 0, 0, 0).await;
        return Err(HostError::Protocol(format!(
            "no common codec: client asked for {} (mask {:?}), host encodes {}",
            hello.codec,
            hello.codec_mask,
            host_codecs().txt_list()
        )));
    };
    let codec = chosen.wire_id();
    tracing::info!(%peer, codec = chosen.name(), "session codec selected");

    let monitor = if args.monitor == 0 {
        windows_capture::monitor::Monitor::primary()
    } else {
        windows_capture::monitor::Monitor::from_index(args.monitor)
    }
    .map_err(|error| format!("monitor {}: {error:?}", args.monitor))?;
    let width = monitor
        .width()
        .map_err(|error| format!("monitor width: {error:?}"))?;
    let height = monitor
        .height()
        .map_err(|error| format!("monitor height: {error:?}"))?;
    let width = width & !1;
    let height = height & !1;
    let target_width = u32::from(hello.width).clamp(320, width) & !1;
    let target_height = u32::from(hello.height).clamp(180, height) & !1;
    let fps = u32::from(hello.fps.max(1))
        .min(args.fps.max(1))
        .clamp(1, 240);
    let bitrate_kbps = hello
        .bitrate_kbps
        .max(1_000)
        .min(args.bitrate_kbps.max(1_000));
    let target_bitrate_bps = bitrate_kbps.saturating_mul(1_000);

    if let (Some(_), true) = (media_token, hello.use_udp()) {
        tracing::info!(%peer, "paired session using authenticated OPV2 UDP");
    }
    // A client that asked for per-session keys gets a fresh nonce; the ack carries it
    // inside the pinned TLS channel. Older clients keep the token-only key.
    let session_nonce = if media_token.is_some() && hello.use_udp() && hello.wants_session_keys() {
        match orchardpane_transport::new_session_nonce() {
            Ok(nonce) => Some(nonce),
            Err(error) => {
                tracing::warn!(
                    ?error,
                    "session nonce unavailable; using the pairing-token key"
                );
                None
            }
        }
    } else {
        None
    };
    let sender = if hello.use_udp() {
        let udp_port = hello.udp_port.unwrap_or(0);
        let session_id = hello.udp_session.unwrap_or(0);
        let peer_addr = SocketAddr::new(peer.ip(), udp_port);
        let config = SenderConfig {
            session_id,
            peer: peer_addr,
            target_bitrate_bps,
            data_shards: 10,
            // HEVC and AV1 are far less tolerant of a missing reference than
            // H.264; AV1 additionally loses the whole temporal unit's frame
            // header with any lost shard.
            // Spend the extra Wi-Fi airtime on two additional parity shards;
            // the receiver still drops a bad frame and requests an IDR if even
            // this cannot reconstruct it.
            parity_shards: if codec == codec::WIRE_H264 { 2 } else { 4 },
            // Keep the interactive queue short. The old eight-frame queue
            // could hold ~133 ms of stale video after a drawing burst.
            queue_frames: 4,
            max_datagram_size: MAX_DATAGRAM_SIZE,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
        };
        let created = match (media_token, session_nonce.as_ref()) {
            (Some(token), Some(nonce)) => {
                ThreadedSender::new_authenticated_session(config, token, nonce)
            }
            (Some(token), None) => ThreadedSender::new_authenticated(config, token),
            (None, _) => ThreadedSender::new(config),
        };
        match created {
            Ok(sender) => Some(Arc::new(sender)),
            Err(error) => {
                tracing::warn!(?error, "OPV2 sender failed; falling back to TCP video");
                None
            }
        }
    } else {
        None
    };
    let transport = u8::from(sender.is_some());
    // An authenticated sender reads sealed client NACKs from its UDP socket.
    let uplink_flags = if sender.is_some() && media_token.is_some() {
        UPLINK_NACK
            | if session_nonce.is_some() {
                orchardpane_transport::SESSION_KEYS
            } else {
                0
            }
    } else {
        0
    };
    // Only advertise the nonce when a sender exists to use it.
    let session_nonce = session_nonce.filter(|_| sender.is_some());
    if session_nonce.is_some() {
        tracing::info!(%peer, "OPV2 media sealed with a per-session key");
    }
    let force_keyframe = Arc::new(AtomicBool::new(false));
    let sink = Arc::new(MediaSink {
        sender: sender.clone(),
        write_tx: packet_tx.clone(),
        last_timing_us: AtomicU64::new(0),
        ready: AtomicBool::new(false),
        codec,
        force_keyframe: Arc::clone(&force_keyframe),
        last_dropped_frames: AtomicU64::new(0),
        parameter_sets: Mutex::new(HashMap::new()),
        latency_window: AtomicLatencyWindow::new(),
        latency_last_rotate_us: AtomicU64::new(0),
        latency_snapshot: Mutex::new(LatencySnapshot::default()),
        latency_sampler: Sampler::new(args.latency_sample),
    });
    send_ack_with_nonce(
        &packet_tx,
        0,
        codec,
        u16::try_from(target_width).unwrap_or(0),
        u16::try_from(target_height).unwrap_or(0),
        u16::try_from(fps).unwrap_or(0),
        0,
        width as f32,
        height as f32,
        transport,
        sender.as_ref().map_or(0, |sender| sender.local_port()),
        uplink_flags,
        session_nonce.as_ref(),
    )
    .await;
    // The ACK is now queued ahead of every timing/video packet. Arm the gate
    // before capture starts so no early encoded frame can precede the ACK.
    sink.ready.store(true, Ordering::Release);
    // Control 21 picks off / PCM / Opus; audio starts off.
    let audio_mode = Arc::new(AtomicU8::new(AudioMode::Off as u8));
    let audio_stop = Arc::new(AtomicBool::new(false));
    // Audio and video share one session epoch so both PTS streams land on the
    // same client playout clock.
    let epoch_us = Arc::new(AtomicU64::new(host_monotonic_us()));
    let audio_bitrate_bps = i32::try_from(args.audio_bitrate_kbps.saturating_mul(1_000))
        .unwrap_or(crate::opus::DEFAULT_BITRATE_BPS);
    // `AudioCapture::start` waits for WASAPI initialization on a dedicated
    // thread and can block for seconds. Keep that off the Tokio worker
    // (RUST-11).
    let audio_output = AudioOutput {
        packet_tx: audio_tx.clone(),
        sender: sender.clone(),
    };
    let audio_mode_start = Arc::clone(&audio_mode);
    let audio_stop_start = Arc::clone(&audio_stop);
    let epoch_start = Arc::clone(&epoch_us);
    let audio_redundancy = args.audio_redundancy;
    let audio_capture = match tokio::task::spawn_blocking(move || {
        AudioCapture::start(
            audio_output,
            audio_mode_start,
            audio_stop_start,
            epoch_start,
            audio_bitrate_bps,
            audio_redundancy,
        )
    })
    .await
    {
        Ok(Ok(capture)) => Some(capture),
        Ok(Err(error)) => {
            tracing::warn!(%error, "system audio capture unavailable");
            None
        }
        Err(error) => {
            tracing::warn!(%error, "audio capture task failed");
            None
        }
    };
    let audio_available = audio_capture.is_some();
    let opus_offered = audio_available && args.opus && crate::opus::available();
    let capabilities = protocol::capabilities_packet(
        u16::try_from(width).unwrap_or(0),
        u16::try_from(height).unwrap_or(0),
        audio_available,
        opus_offered,
    );
    if let Err(error) = packet_tx.send(capabilities).await {
        tracing::debug!(?error, "packet_tx.send failed");
    }

    let flags = Arc::new(CaptureFlags {
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe,
        wgc_closed: Arc::new(AtomicBool::new(false)),
        epoch_us: Arc::clone(&epoch_us),
        sink,
        fps,
        bitrate_bps: target_bitrate_bps,
        desired_width: std::sync::atomic::AtomicU32::new(target_width),
        desired_height: std::sync::atomic::AtomicU32::new(target_height),
        desired_bitrate_bps: std::sync::atomic::AtomicU32::new(target_bitrate_bps),
        desired_fps: std::sync::atomic::AtomicU32::new(fps),
        codec,
        encode_quality: args.encode_quality,
    });
    // Starting the WGC worker path can wait up to five seconds for its child
    // process to connect, so run it on the blocking pool (RUST-11).
    let capture_flags = Arc::clone(&flags);
    let mut capture: Option<WindowsCaptureControl> =
        match tokio::task::spawn_blocking(move || WindowsCapture::start(monitor, capture_flags))
            .await
        {
            Ok(Ok(control)) => Some(control),
            Ok(Err(error)) => {
                tracing::error!(%error, "capture failed to start");
                None
            }
            Err(error) => {
                tracing::error!(%error, "capture start task failed");
                None
            }
        };
    tracing::info!(
        source_width = width,
        source_height = height,
        width = target_width,
        height = target_height,
        fps,
        bitrate_kbps,
        transport,
        codec,
        "streaming"
    );

    let mut injector = InputInjector::new(0, 0, width, height);
    let permission = GuestPermission {
        allow_mouse: !access.view_only,
        allow_keyboard: !access.view_only,
        allow_clipboard: !access.view_only,
    };
    if access.view_only {
        tracing::info!(%peer, "viewer is watch-only; input and clipboard are ignored");
    }
    // Opt-in input diagnostics for end-to-end tests. Mouse movement is
    // high-rate, so only every 60th move is logged; clicks, wheel, and keys
    // are always logged.
    let log_input =
        args.log_input || std::env::var("ORCHARD_LOG_INPUT").is_ok_and(|value| value == "1");
    if log_input {
        tracing::info!(%peer, "input diagnostics enabled for this session");
    }
    let mut mouse_events = 0u64;
    let stats_task = sender.clone().map(|sender| {
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(10));
            interval.tick().await;
            loop {
                interval.tick().await;
                log_sender_stats(&sender, "OPV2 sender stats");
            }
        })
    });

    // Tauri pings every second and Android sends a receiver report every
    // second while UDP is active. A TCP-only Android viewer sends nothing
    // between input events, so only arm the idle deadline after the client has
    // shown that it sends keepalives; otherwise a static watcher would be
    // disconnected even though it is receiving video.
    let mut keepalive_seen = false;
    let result = loop {
        let packet = if keepalive_seen {
            if let Ok(packet) =
                tokio::time::timeout(IDLE_TIMEOUT, protocol::read_packet(&mut read_half)).await
            {
                packet
            } else {
                tracing::warn!(%peer, "client idle for {IDLE_TIMEOUT:?}; dropping the connection");
                break Err(HostError::Timeout("read packet: idle"));
            }
        } else {
            protocol::read_packet(&mut read_half).await
        };
        let (kind, payload) =
            packet.map_err(|error| HostError::Protocol(format!("read packet: {error}")))?;
        if matches!(kind, TYPE_PING | TYPE_FEEDBACK) {
            keepalive_seen = true;
        }
        if log_input {
            tracing::debug!(%peer, kind, length = payload.len(), "input packet");
        }
        match kind {
            TYPE_MOUSE => {
                if let Some(event) = MouseEvent::parse(&payload) {
                    mouse_events = mouse_events.wrapping_add(1);
                    if log_input
                        && (event.action != 0
                            || event.buttons != 0
                            || mouse_events.is_multiple_of(60))
                    {
                        tracing::info!(
                            %peer,
                            x = event.x,
                            y = event.y,
                            buttons = event.buttons,
                            action = event.action,
                            scroll_x = event.scroll_x,
                            scroll_y = event.scroll_y,
                            "input: mouse"
                        );
                    }
                    if event.action == 4 {
                        // Pointer-locked gaming path: x/y carry signed pixel
                        // deltas; buttons and wheel are applied atomically.
                        // A local viewer would read the injected movement back
                        // as new pointer-lock input and drive the cursor into a
                        // feedback loop, so require a remote client.
                        if !local_client {
                            injector.inject_relative_pointer(
                                rfb_buttons(event.buttons),
                                event.x.cast_signed(),
                                event.y.cast_signed(),
                                event.scroll_x,
                                event.scroll_y,
                                &permission,
                            );
                        }
                    } else {
                        injector.inject_pointer(
                            rfb_buttons(event.buttons),
                            event.x,
                            event.y,
                            &permission,
                        );
                        if event.action == 3 {
                            injector.inject_scroll(event.scroll_x, event.scroll_y, &permission);
                        }
                    }
                }
            }
            TYPE_KEY => {
                if let Some(event) = KeyEvent::parse(&payload) {
                    if log_input {
                        tracing::info!(
                            %peer,
                            down = event.down,
                            keysym = %format!("0x{:04x}", event.keysym),
                            "input: key"
                        );
                    }
                    injector.inject_key(event.down, event.keysym, &permission);
                }
            }
            TYPE_GAMEPAD if !access.view_only => {
                if let Some(event) = GamepadEvent::parse(&payload)
                    && log_input
                {
                    tracing::debug!(
                        %peer,
                        id = event.id,
                        buttons = event.buttons,
                        lt = event.left_trigger,
                        rt = event.right_trigger,
                        lx = event.left_stick_x,
                        ly = event.left_stick_y,
                        "input: gamepad"
                    );
                }
            }
            TYPE_CONTROL => {
                if let Some(event) = ControlEvent::parse(&payload) {
                    match event.command {
                        CONTROL_REQUEST_CAPABILITIES => {
                            let capabilities = protocol::capabilities_packet(
                                u16::try_from(width).unwrap_or(0),
                                u16::try_from(height).unwrap_or(0),
                                audio_available,
                                opus_offered,
                            );
                            if let Err(error) = packet_tx.send(capabilities).await {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        CONTROL_AUDIO => {
                            handle_audio_control(
                                access,
                                peer,
                                event,
                                &audio_mode,
                                opus_offered,
                                sender.is_some(),
                            );
                        }
                        CONTROL_CLIPBOARD_READ if permission.allow_clipboard => {
                            // Opening the clipboard retries with short sleeps;
                            // keep that off the async worker (RUST-11).
                            let text = tokio::task::spawn_blocking(crate::clipboard::read_text)
                                .await
                                .ok()
                                .flatten()
                                .unwrap_or_default();
                            tracing::info!(bytes = text.len(), "clipboard read");
                            if let Err(error) =
                                packet_tx.send(protocol::clipboard_packet(&text)).await
                            {
                                tracing::debug!(?error, "packet_tx.send failed");
                            }
                        }
                        _ => handle_control(
                            access,
                            peer,
                            event,
                            &flags,
                            sender.as_ref(),
                            fps,
                            bitrate_kbps,
                        ),
                    }
                }
            }
            TYPE_CLIPBOARD if permission.allow_clipboard => {
                if payload.len() <= protocol::CLIPBOARD_LIMIT {
                    match String::from_utf8(payload) {
                        Ok(text) => {
                            let bytes = text.len();
                            let written = tokio::task::spawn_blocking(move || {
                                crate::clipboard::write_text(&text)
                            })
                            .await
                            .unwrap_or(false);
                            if written {
                                tracing::info!(bytes, "clipboard updated");
                            } else {
                                tracing::warn!("clipboard update failed");
                                if let Err(error) = packet_tx
                                    .send(protocol::notice_packet(
                                        "Could not update the host clipboard",
                                    ))
                                    .await
                                {
                                    tracing::debug!(?error, "packet_tx.send failed");
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "clipboard payload is not UTF-8");
                        }
                    }
                }
            }
            TYPE_PING => {
                let client_send = read_u64(&payload, 0).unwrap_or(0);
                let recv = host_monotonic_us();
                if let Err(error) = packet_tx.try_send(protocol::pong_packet(
                    client_send,
                    recv,
                    host_monotonic_us(),
                )) {
                    tracing::debug!(?error, "packet_tx.try_send failed");
                }
            }
            TYPE_NACK => {
                if let (Some(sender), Some(event)) = (&sender, NackEvent::parse(&payload))
                    && let Err(error) = sender.nack(NackRequest {
                        frame_id: event.frame_id,
                        pts_us: 0,
                        fec_group_id: event.group_id,
                        indices: event.indices,
                    })
                {
                    tracing::debug!(?error, "sender.nack failed");
                }
            }
            TYPE_FEEDBACK => {
                if let (Some(sender), Some(event)) = (&sender, FeedbackEvent::parse(&payload)) {
                    tracing::debug!(
                        received = event.received_packets,
                        lost = event.lost_packets,
                        nacks = event.nack_requests,
                        recovered = event.fec_recovered_packets,
                        rtt_ms = event.rtt_ms,
                        gap_p95_ms = event.arrival_gap_p95_ms,
                        decode_queue = event.decode_queue,
                        playout_queue = event.playout_queue,
                        "receiver report"
                    );
                    let report = ReceiverReport {
                        received_packets: event.received_packets,
                        lost_packets: event.lost_packets,
                        nack_requests: event.nack_requests,
                        fec_recovered_packets: event.fec_recovered_packets,
                        rtt_ms: event.rtt_ms,
                        arrival_gap_p95_ms: event.arrival_gap_p95_ms,
                        decode_queue: event.decode_queue,
                        playout_queue: event.playout_queue,
                    };
                    match sender.feedback(report) {
                        Ok(decision) if decision.changed => {
                            let width = scaled_dimension(target_width, decision.resolution_percent);
                            let height =
                                scaled_dimension(target_height, decision.resolution_percent);
                            // The sender applies parity itself. Only a new
                            // bitrate or size needs NVENC, and its restart
                            // sends the IDR; a parity-only change must not.
                            if store_encoder_target(
                                &flags,
                                width,
                                height,
                                decision.target_bitrate_bps,
                            ) {
                                tracing::info!(
                                    width,
                                    height,
                                    bitrate_bps = decision.target_bitrate_bps,
                                    parity = decision.fec_parity_shards,
                                    resolution_percent = decision.resolution_percent,
                                    reason = ?decision.reason,
                                    trigger = ?decision.trigger,
                                    loss_per_mille = decision.loss_per_mille,
                                    nack_per_mille = decision.nack_per_mille,
                                    rtt_ms = event.rtt_ms,
                                    rtt_floor_ms = decision.rtt_floor_ms,
                                    gap_p95_ms = event.arrival_gap_p95_ms,
                                    received = event.received_packets,
                                    "ABR reconfiguring NVENC"
                                );
                            } else {
                                tracing::debug!(
                                    parity = decision.fec_parity_shards,
                                    reason = ?decision.reason,
                                    "ABR changed FEC parity only"
                                );
                            }
                        }
                        Ok(_) => {}
                        Err(error) => tracing::warn!(?error, "ABR feedback rejected"),
                    }
                }
            }
            _ => {}
        }
    };

    if let Some(task) = stats_task {
        task.abort();
    }
    if let Some(sender) = &sender {
        log_sender_stats(sender, "OPV2 sender stats at session end");
    }
    flags.stop.store(true, Ordering::Relaxed);
    if let Some(control) = capture.take() {
        // Teardown joins capture threads; do not block a Tokio worker.
        if let Err(error) = tokio::task::spawn_blocking(move || control.stop()).await {
            tracing::warn!(%error, "capture stop task failed");
        }
    }
    audio_mode.store(AudioMode::Off as u8, Ordering::Relaxed);
    audio_stop.store(true, Ordering::Relaxed);
    if let Some(audio) = audio_capture {
        // `AudioCapture::stop` joins the WASAPI thread.
        if let Err(error) = tokio::task::spawn_blocking(move || audio.stop()).await {
            tracing::warn!(%error, "audio stop task failed");
        }
    }
    injector.release_all();
    writer.abort();
    result
}

fn log_sender_stats(sender: &ThreadedSender, message: &'static str) {
    let stats = sender.stats();
    tracing::info!(
        frames_sent = stats.frames_sent,
        packets_sent = stats.packets_sent,
        bytes_sent = stats.bytes_sent,
        dropped_frames = stats.dropped_frames,
        dropped_packets = stats.dropped_packets,
        retransmits = stats.retransmits,
        send_errors = stats.send_errors,
        uplink_nacks = stats.uplink_nacks,
        "{message}"
    );
}

/// Stores a new NVENC target. Returns false when it equals the current one,
/// so the capture thread neither restarts the encoder nor sends an IDR.
fn store_encoder_target(flags: &CaptureFlags, width: u32, height: u32, bitrate_bps: u32) -> bool {
    let unchanged = flags.desired_width.load(Ordering::Relaxed) == width
        && flags.desired_height.load(Ordering::Relaxed) == height
        && flags.desired_bitrate_bps.load(Ordering::Relaxed) == bitrate_bps;
    if unchanged {
        return false;
    }
    flags.desired_width.store(width, Ordering::Relaxed);
    flags.desired_height.store(height, Ordering::Relaxed);
    flags
        .desired_bitrate_bps
        .store(bitrate_bps, Ordering::Relaxed);
    true
}

/// Scales a negotiated dimension by an ABR rung while keeping it even.
fn scaled_dimension(base: u32, percent: u8) -> u32 {
    let percent = u32::from(percent.clamp(50, 100));
    (base.saturating_mul(percent) / 100).max(2) & !1
}

fn handle_control(
    access: ViewerAccess,
    peer: SocketAddr,
    event: ControlEvent,
    flags: &CaptureFlags,
    sender: Option<&Arc<ThreadedSender>>,
    fps: u32,
    bitrate_kbps: u32,
) {
    if access.view_only && protocol::view_only_control_allowed(event.command) == Some(false) {
        tracing::warn!(
            %peer,
            command = event.command,
            "view-only guest control command rejected"
        );
        return;
    }
    match event.command {
        CONTROL_REQUEST_KEYFRAME => {
            flags.force_keyframe.store(true, Ordering::Relaxed);
        }
        CONTROL_SET_BITRATE => {
            let kbps = event.value.clamp(1_000, bitrate_kbps.max(1_000));
            let bps = kbps.saturating_mul(1_000);
            flags.desired_bitrate_bps.store(bps, Ordering::Relaxed);
            flags.force_keyframe.store(true, Ordering::Relaxed);
            if let Some(sender) = sender
                && let Err(error) = sender.set_bitrate(bps)
            {
                tracing::warn!(?error, "client bitrate request rejected by sender");
            }
            tracing::info!(
                requested_kbps = kbps,
                current_kbps = bitrate_kbps,
                "client requested a new bitrate; restarting NVENC"
            );
        }
        CONTROL_SET_FPS => {
            let requested = event.value.clamp(1, 240);
            flags
                .desired_fps
                .store(requested, std::sync::atomic::Ordering::Relaxed);
            tracing::info!(
                requested,
                current = fps,
                "client requested a new frame rate; NVENC will reconfigure"
            );
        }
        _ => {}
    }
}

/// Applies control 21. Returns false when a view-only guest is denied.
///
/// `audio_mode` is per connection (each `serve_client` owns its own
/// `AudioCapture` and state), but the operator's policy blocks view-only
/// guests from changing it regardless.
fn handle_audio_control(
    access: ViewerAccess,
    peer: SocketAddr,
    event: ControlEvent,
    audio_mode: &AtomicU8,
    opus_offered: bool,
    sender_available: bool,
) -> bool {
    if access.view_only && protocol::view_only_control_allowed(event.command) == Some(false) {
        tracing::warn!(
            %peer,
            command = event.command,
            "view-only guest control command rejected"
        );
        return false;
    }
    let mode = AudioMode::from_control(event.value, opus_offered);
    let previous = audio_mode.swap(mode as u8, Ordering::Relaxed);
    if previous != mode as u8 {
        let route = match (mode, sender_available) {
            (AudioMode::Opus, true) => " over OPV2 UDP",
            (AudioMode::Opus, false) => " over TCP",
            _ => "",
        };
        tracing::info!(value = event.value, "client audio: {}{route}", mode.name());
    }
    true
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
async fn send_ack(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
) {
    send_ack_with_nonce(
        tx,
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        None,
    )
    .await;
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
async fn send_ack_with_nonce(
    tx: &mpsc::Sender<Vec<u8>>,
    status: u8,
    codec: u8,
    width: u16,
    height: u16,
    fps: u16,
    display_id: u32,
    point_width: f32,
    point_height: f32,
    transport: u8,
    udp_source_port: u16,
    uplink_flags: u8,
    session_nonce: Option<&[u8; orchardpane_transport::SESSION_NONCE_LEN]>,
) {
    let packet = protocol::hello_ack_with_nonce(
        status,
        codec,
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        transport,
        udp_source_port,
        uplink_flags,
        session_nonce,
    );
    if let Err(error) = tx.send(packet).await {
        tracing::debug!(?error, "tx.send failed");
    }
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let slice = bytes.get(offset..offset + 8)?;
    let value: [u8; 8] = slice.try_into().ok()?;
    Some(u64::from_be_bytes(value))
}

/// Converts an OrchardStream mouse button mask (1 left, 2 right, 4 middle) to the
/// VNC convention the input injector uses (1 left, 2 middle, 4 right). Passing the
/// mask through unchanged swapped right and middle clicks.
fn rfb_buttons(buttons: u8) -> u8 {
    (buttons & 1) | ((buttons & 2) << 1) | ((buttons & 4) >> 1) | (buttons & !7)
}

fn ensure_parameter_sets(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
    codec: u8,
) -> Option<Vec<u8>> {
    if codec == codec::WIRE_AV1 {
        return ensure_av1_sequence_header(cache, data, keyframe);
    }
    let units = parameter_set_ranges(data, codec);
    let mut cache = cache.lock().ok()?;
    let required: &[u8] = if codec == 2 { &[32, 33, 34] } else { &[7, 8] };
    let mut present = [false; 3];
    for (nal_type, start, end) in units {
        cache.insert((codec, nal_type), data[start..end].to_vec());
        if let Some(index) = required.iter().position(|type_id| *type_id == nal_type) {
            present[index] = true;
        }
    }
    if !keyframe {
        return None;
    }
    // An encoder may emit a keyframe with only a subset of the parameter sets.
    // The client needs all of them before it can build a decoder; prepend the
    // missing cached sets instead of sending an unusable keyframe.
    let mut augmented = Vec::new();
    for (index, type_id) in required.iter().enumerate() {
        if !present[index]
            && let Some(set) = cache.get(&(codec, *type_id))
        {
            augmented.extend_from_slice(set);
        }
    }
    if augmented.is_empty() {
        return None;
    }
    augmented.extend_from_slice(data);
    Some(augmented)
}

/// AV1 counterpart of [`ensure_parameter_sets`]: remembers the sequence header
/// and re-inserts it into a keyframe that lacks one. A temporal unit that does
/// not parse is forwarded untouched.
fn ensure_av1_sequence_header(
    cache: &Mutex<ParameterSetCache>,
    data: &[u8],
    keyframe: bool,
) -> Option<Vec<u8>> {
    let mut cache = cache.lock().ok()?;
    let key = (codec::WIRE_AV1, av1::OBU_SEQUENCE_HEADER);
    if let Some(header) = av1::find_sequence_header(data) {
        cache.insert(key, header.to_vec());
        return None;
    }
    if !keyframe {
        return None;
    }
    let header = cache.get(&key)?;
    av1::insert_sequence_header(data, header)
}

fn parameter_set_ranges(data: &[u8], codec: u8) -> Vec<(u8, usize, usize)> {
    let mut output = Vec::new();
    for (start, header, end) in nal_ranges(data) {
        let unit = data[header];
        let nal_type = if codec == 2 {
            (unit >> 1) & 0x3F
        } else {
            unit & 0x1F
        };
        let wanted = if codec == 2 {
            matches!(nal_type, 32..=34)
        } else {
            matches!(nal_type, 7 | 8)
        };
        if wanted {
            output.push((nal_type, start, end));
        }
    }
    output
}

fn nal_ranges(data: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut starts = Vec::new();
    let mut index = 0;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 {
            if data[index + 2] == 1 {
                starts.push((index, index + 3));
                index += 3;
                continue;
            }
            if index + 3 < data.len() && data[index + 2] == 0 && data[index + 3] == 1 {
                starts.push((index, index + 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    let mut ranges = Vec::with_capacity(starts.len());
    for (position, (start, header)) in starts.iter().enumerate() {
        let end = starts
            .get(position + 1)
            .map_or(data.len(), |(next, _)| *next);
        if *header < end {
            ranges.push((*start, *header, end));
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    #[test]
    fn stream_buttons_map_to_the_injector_convention() {
        // left stays left
        assert_eq!(rfb_buttons(1), 1);
        // protocol right (2) becomes the injector's right (4), middle (4) becomes 2
        assert_eq!(rfb_buttons(2), 4);
        assert_eq!(rfb_buttons(4), 2);
        assert_eq!(rfb_buttons(1 | 2 | 4), 7);
        assert_eq!(rfb_buttons(0), 0);
    }

    #[test]
    fn latency_window_helpers_pack_three_host_stages() {
        let mut snapshot = LatencySnapshot::default();
        let mut stage = |stage: Stage, p50_us, p95_us, samples| {
            if let Some(slot) = snapshot.stages.get_mut(stage.index()) {
                *slot = StagePercentiles {
                    p50_us,
                    p95_us,
                    p99_us: p95_us + 100,
                    samples,
                };
            }
        };
        stage(Stage::Capture, 900, 1_100, 60);
        stage(Stage::Encode, 3_500, 4_000, 60);
        stage(Stage::Send, 120, 200, 60);
        assert_eq!(
            window_percentiles(&snapshot),
            [[900, 1_100, 1_200], [3_500, 4_000, 4_100], [120, 200, 300]]
        );
        assert_eq!(window_samples(&snapshot), 60);

        let empty = window_percentiles(&LatencySnapshot::default());
        assert_eq!(empty, [[0; 3]; 3], "missing stages are zero, not stale");
        assert_eq!(window_samples(&LatencySnapshot::default()), 0);
    }

    use super::*;
    use orchardpane_pairing::{PairingKey, open_paired, open_paired_v2};

    const E2E_PIN: &str = "482190";

    async fn free_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind free port");
        listener.local_addr().expect("free port address").port()
    }

    struct TestHost {
        port: u16,
        key_file: PathBuf,
        shutdown: tokio::sync::watch::Sender<bool>,
        task: tokio::task::JoinHandle<Result<(), HostError>>,
        pin_updates: tokio::sync::watch::Receiver<PinUpdate>,
    }

    async fn next_pin_update(receiver: &mut tokio::sync::watch::Receiver<PinUpdate>) -> PinUpdate {
        tokio::time::timeout(Duration::from_secs(5), receiver.changed())
            .await
            .expect("timed out waiting for a PIN update")
            .expect("PIN update");
        receiver.borrow_and_update().clone()
    }

    async fn start_test_host(allow_legacy_pairing: bool) -> TestHost {
        let port = free_port().await;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let key_file = std::env::temp_dir().join(format!(
            "orchardpane-e2e-{}-{unique}.key",
            std::process::id()
        ));
        let (pin_updates, pin_receiver) = tokio::sync::watch::channel(PinUpdate::inactive());
        let args = HostArgs {
            bind: "127.0.0.1".to_string(),
            port,
            fps: 5,
            bitrate_kbps: 1000,
            monitor: 1,
            log_input: false,
            pairing_key_file: Some(key_file.display().to_string()),
            pairing_pin: Some(E2E_PIN.to_string()),
            allow_legacy_pairing,
            pin_tracker: None,
            pin_updates: Some(pin_updates),
            opus: false,
            audio_bitrate_kbps: 64,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: true,
            latency_sample: 60,
        };
        let (shutdown, rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move { run_with_shutdown(args, rx).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        TestHost {
            port,
            key_file,
            shutdown,
            task,
            pin_updates: pin_receiver,
        }
    }

    async fn stop_test_host(host: TestHost) {
        let _ = host.shutdown.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), host.task).await;
        let _ = std::fs::remove_file(&host.key_file);
        let _ = std::fs::remove_file(format!("{}.clients.json", host.key_file.display()));
        let _ = std::fs::remove_dir_all(format!("{}.identity", host.key_file.display()));
    }

    #[tokio::test]
    async fn e2e_v2_client_pairs_with_the_host_and_token_reconnects() {
        let host = start_test_host(false).await;
        let stream = TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("connect");
        let (tls, key) = open_paired_v2(stream, E2E_PIN, "client-e2e-v2")
            .await
            .expect("OPA2 pairing");
        assert_ne!(key.token(), &[0u8; 32]);
        drop(tls);

        // The PIN is consumed, but the PAKE-derived token reconnects with OPA1
        // even though legacy *PIN* pairing is disabled.
        let stream = TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("reconnect");
        let tls = open_paired(stream, &key)
            .await
            .expect("token reconnect after OPA2 enrolment");
        drop(tls);
        stop_test_host(host).await;
    }

    #[derive(Clone, Default)]
    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log buffer").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn e2e_logs_never_contain_the_pin() {
        let buffer = LogBuffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        // A successful pairing logs the startup and completion paths, then
        // rotates the PIN and sends it through the update channel.
        let mut success_host = start_test_host(false).await;
        let mut pins = Vec::new();
        let mut update = next_pin_update(&mut success_host.pin_updates).await;
        if let Some(pin) = update.take_pin() {
            pins.push(pin);
        }
        let stream = TcpStream::connect(("127.0.0.1", success_host.port))
            .await
            .expect("connect success host");
        let (tls, _key) = open_paired_v2(stream, E2E_PIN, "client-log-test")
            .await
            .expect("OPA2 pairing");
        drop(tls);
        let mut update = next_pin_update(&mut success_host.pin_updates).await;
        if let Some(pin) = update.take_pin() {
            pins.push(pin);
        }
        stop_test_host(success_host).await;

        // Five wrong PIN tokens exercise the failure path and the rotation.
        let mut failure_host = start_test_host(true).await;
        let mut update = next_pin_update(&mut failure_host.pin_updates).await;
        if let Some(pin) = update.take_pin() {
            pins.push(pin);
        }
        for _ in 0..5 {
            let stream = TcpStream::connect(("127.0.0.1", failure_host.port))
                .await
                .expect("connect failure host");
            let wrong = PairingKey::from_pin("000000");
            assert!(open_paired(stream, &wrong).await.is_err());
            let mut update = next_pin_update(&mut failure_host.pin_updates).await;
            if let Some(pin) = update.take_pin() {
                pins.push(pin);
            }
        }
        stop_test_host(failure_host).await;

        drop(guard);
        let output =
            String::from_utf8(buffer.0.lock().expect("log buffer").clone()).expect("utf-8 logs");
        assert!(
            !output.contains(E2E_PIN),
            "the live PIN leaked into tracing: {output}"
        );
        for pin in &pins {
            assert!(
                !output.contains(pin),
                "a rotated PIN leaked into tracing: {pin}"
            );
        }
        assert!(
            !output.contains("pin=") && !output.contains("pin ="),
            "a pin tracing field leaked: {output}"
        );
    }

    #[tokio::test]
    async fn e2e_existing_pairing_code_still_reconnects() {
        let port = free_port().await;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let key_file = std::env::temp_dir().join(format!(
            "orchardpane-e2e-token-{}-{unique}.key",
            std::process::id()
        ));
        let args = HostArgs {
            bind: "127.0.0.1".to_string(),
            port,
            fps: 5,
            bitrate_kbps: 1000,
            monitor: 1,
            log_input: false,
            pairing_key_file: Some(key_file.display().to_string()),
            pairing_pin: None,
            allow_legacy_pairing: true,
            pin_tracker: None,
            pin_updates: None,
            opus: false,
            audio_bitrate_kbps: 64,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: true,
            latency_sample: 60,
        };
        let (shutdown, rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move { run_with_shutdown(args, rx).await });
        tokio::time::sleep(Duration::from_millis(200)).await;
        let code = std::fs::read_to_string(&key_file).expect("pairing code");
        let key = PairingKey::parse(&code).expect("parse pairing code");
        let stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        let tls = open_paired(stream, &key)
            .await
            .expect("stored token reconnect");
        drop(tls);
        let _ = shutdown.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        let _ = std::fs::remove_file(&key_file);
        let _ = std::fs::remove_file(format!("{}.clients.json", key_file.display()));
        let _ = std::fs::remove_dir_all(format!("{}.identity", key_file.display()));
    }

    #[tokio::test]
    async fn pin_update_rotates_after_success() {
        let mut host = start_test_host(false).await;
        let initial = next_pin_update(&mut host.pin_updates).await;
        assert_eq!(initial.pin.as_deref(), Some(E2E_PIN));
        assert!(initial.active);
        assert_eq!(initial.attempts_remaining, 5);

        let stream = TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("connect");
        let (tls, _key) = open_paired_v2(stream, E2E_PIN, "client-pin-update")
            .await
            .expect("OPA2 pairing");
        drop(tls);

        let updated = next_pin_update(&mut host.pin_updates).await;
        assert!(updated.active);
        assert_eq!(updated.attempts_remaining, 5);
        assert!(updated.expires_at_ms.is_some());
        assert_ne!(updated.pin.as_deref(), Some(E2E_PIN));
        stop_test_host(host).await;
    }

    #[tokio::test(start_paused = true)]
    async fn pin_update_rotates_after_expiry() {
        let mut host = start_test_host(false).await;
        let initial = next_pin_update(&mut host.pin_updates).await;
        assert_eq!(initial.pin.as_deref(), Some(E2E_PIN));

        tokio::time::advance(Duration::from_secs(121)).await;
        let updated = next_pin_update(&mut host.pin_updates).await;
        assert!(updated.active);
        assert_eq!(updated.attempts_remaining, 5);
        assert!(updated.expires_at_ms.is_some());
        assert_ne!(updated.pin.as_deref(), Some(E2E_PIN));
        stop_test_host(host).await;
    }

    #[tokio::test(flavor = "current_thread", start_paused = true)]
    async fn e2e_logs_never_contain_the_pin_on_expiry() {
        let buffer = LogBuffer::default();
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_max_level(tracing::Level::TRACE)
            .finish();
        let guard = tracing::subscriber::set_default(subscriber);

        let mut host = start_test_host(false).await;
        let initial = next_pin_update(&mut host.pin_updates).await;
        let first_pin = initial.pin.clone().expect("initial PIN");
        tokio::time::advance(Duration::from_secs(121)).await;
        let expired = next_pin_update(&mut host.pin_updates).await;
        let second_pin = expired.pin.clone().expect("rotated PIN");
        stop_test_host(host).await;
        drop(guard);

        let output =
            String::from_utf8(buffer.0.lock().expect("log buffer").clone()).expect("utf-8 logs");
        assert!(!output.contains(&first_pin), "expired PIN leaked into logs");
        assert!(
            !output.contains(&second_pin),
            "rotated PIN leaked into logs"
        );
        assert!(!output.contains("pin=") && !output.contains("pin ="));
    }

    #[tokio::test]
    async fn pin_update_rotates_after_five_failures() {
        let mut host = start_test_host(true).await;
        let initial = next_pin_update(&mut host.pin_updates).await;
        assert_eq!(initial.pin.as_deref(), Some(E2E_PIN));

        let mut last = initial;
        for _ in 0..5 {
            let stream = TcpStream::connect(("127.0.0.1", host.port))
                .await
                .expect("connect");
            let wrong = PairingKey::from_pin("000000");
            assert!(open_paired(stream, &wrong).await.is_err());
            last = next_pin_update(&mut host.pin_updates).await;
        }
        assert!(last.active);
        assert_eq!(last.attempts_remaining, 5);
        assert_ne!(last.pin.as_deref(), Some(E2E_PIN));
        stop_test_host(host).await;
    }

    #[tokio::test]
    async fn e2e_v1_client_works_when_legacy_is_allowed() {
        let host = start_test_host(true).await;
        let stream = TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("connect");
        let key = PairingKey::from_pin(E2E_PIN);
        let tls = open_paired(stream, &key).await.expect("OPA1 pairing");
        drop(tls);
        stop_test_host(host).await;
    }

    #[tokio::test]
    async fn e2e_v1_client_is_rejected_when_legacy_is_disallowed() {
        let host = start_test_host(false).await;
        let stream = TcpStream::connect(("127.0.0.1", host.port))
            .await
            .expect("connect");
        let key = PairingKey::from_pin(E2E_PIN);
        assert!(open_paired(stream, &key).await.is_err());
        stop_test_host(host).await;
    }

    #[tokio::test]
    async fn timing_packet_cannot_leave_before_the_ack_gate_opens() {
        let (tx, mut rx) = mpsc::channel(8);
        let sink = MediaSink {
            sender: None,
            write_tx: tx.clone(),
            last_timing_us: AtomicU64::new(0),
            ready: AtomicBool::new(false),
            codec: 1,
            force_keyframe: Arc::new(AtomicBool::new(false)),
            last_dropped_frames: AtomicU64::new(0),
            parameter_sets: Mutex::new(HashMap::new()),
            latency_window: AtomicLatencyWindow::new(),
            latency_last_rotate_us: AtomicU64::new(0),
            latency_snapshot: Mutex::new(LatencySnapshot::default()),
            latency_sampler: Sampler::new(60),
        };
        send_ack(&tx, 0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 0, 0, 0).await;
        sink.deliver(b"frame", true, 10, 100, 200);
        let ack = rx.recv().await.expect("ack");
        assert_eq!(ack[4], protocol::TYPE_ACK);
        let video = rx.recv().await.expect("video");
        assert_eq!(video[4], protocol::TYPE_VIDEO);
        assert!(
            rx.try_recv().is_err(),
            "unarmed sink must not emit a timing packet"
        );

        sink.ready.store(true, Ordering::Release);
        sink.deliver(b"frame", false, 11, 200, 900_000);
        assert_eq!(rx.recv().await.expect("video")[4], protocol::TYPE_VIDEO);
        assert_eq!(rx.recv().await.expect("timing")[4], protocol::TYPE_TIMING);
    }

    #[test]
    fn parity_only_abr_change_leaves_the_encoder_alone() {
        let (tx, _rx) = mpsc::channel(1);
        let flags = CaptureFlags {
            stop: Arc::new(AtomicBool::new(false)),
            force_keyframe: Arc::new(AtomicBool::new(false)),
            wgc_closed: Arc::new(AtomicBool::new(false)),
            epoch_us: Arc::new(AtomicU64::new(0)),
            sink: Arc::new(MediaSink {
                sender: None,
                write_tx: tx,
                last_timing_us: AtomicU64::new(0),
                ready: AtomicBool::new(false),
                codec: 1,
                force_keyframe: Arc::new(AtomicBool::new(false)),
                last_dropped_frames: AtomicU64::new(0),
                parameter_sets: Mutex::new(HashMap::new()),
                latency_window: AtomicLatencyWindow::new(),
                latency_last_rotate_us: AtomicU64::new(0),
                latency_snapshot: Mutex::new(LatencySnapshot::default()),
                latency_sampler: Sampler::new(60),
            }),
            fps: 30,
            bitrate_bps: 8_000_000,
            desired_width: std::sync::atomic::AtomicU32::new(1280),
            desired_height: std::sync::atomic::AtomicU32::new(720),
            desired_bitrate_bps: std::sync::atomic::AtomicU32::new(8_000_000),
            desired_fps: std::sync::atomic::AtomicU32::new(30),
            codec: 1,
            encode_quality: false,
        };
        assert!(!store_encoder_target(&flags, 1280, 720, 8_000_000));
        assert!(store_encoder_target(&flags, 1280, 720, 6_800_000));
        assert_eq!(flags.desired_bitrate_bps.load(Ordering::Relaxed), 6_800_000);
        assert!(store_encoder_target(&flags, 960, 540, 6_800_000));
        assert_eq!(flags.desired_width.load(Ordering::Relaxed), 960);
        assert!(
            !flags.force_keyframe.load(Ordering::Relaxed),
            "the NVENC restart, not the ABR handler, sends the IDR"
        );
    }

    #[test]
    fn viewer_slots_cap_concurrency_and_free_on_drop() {
        let active = Arc::new(AtomicUsize::new(0));
        let first = ViewerSlot::acquire(&active, 2).expect("first slot");
        let second = ViewerSlot::acquire(&active, 2).expect("second slot");
        assert!(ViewerSlot::acquire(&active, 2).is_none(), "cap reached");
        drop(first);
        let third = ViewerSlot::acquire(&active, 2).expect("slot freed by drop");
        drop((second, third));
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    /// RUST-10: a client that connects but never sends a hello must not hold a
    /// viewer slot. Time is paused so the test takes no real seconds.
    #[tokio::test(start_paused = true)]
    async fn hello_timeout_releases_slot() {
        let (client, server) = tokio::io::duplex(64);
        let active = Arc::new(AtomicUsize::new(0));
        let slot = ViewerSlot::acquire(&active, 1).expect("viewer slot");
        assert_eq!(active.load(Ordering::Acquire), 1);
        let args = HostArgs::default();
        let peer: SocketAddr = "127.0.0.1:54321".parse().expect("peer address");
        let task = tokio::spawn(async move {
            let result =
                serve_client(server, peer, &args, ViewerAccess { view_only: false }, None).await;
            drop(slot);
            result
        });
        tokio::task::yield_now().await;
        tokio::time::advance(HELLO_TIMEOUT + Duration::from_millis(1)).await;
        let result = task.await.expect("serve_client task");
        assert!(
            matches!(result, Err(HostError::Timeout("read hello"))),
            "the silent client must be dropped with a typed timeout, got {result:?}"
        );
        assert_eq!(
            active.load(Ordering::Acquire),
            0,
            "the viewer slot must be released"
        );
        drop(client);
    }

    struct NullSink;

    impl FrameSink for NullSink {
        fn deliver(&self, _data: &[u8], _keyframe: bool, _pts_us: u64, _c: u64, _s: u64) {}
    }

    fn control_flags(fps: u32, bitrate_bps: u32) -> CaptureFlags {
        CaptureFlags {
            stop: Arc::new(AtomicBool::new(false)),
            force_keyframe: Arc::new(AtomicBool::new(false)),
            wgc_closed: Arc::new(AtomicBool::new(false)),
            epoch_us: Arc::new(AtomicU64::new(0)),
            sink: Arc::new(NullSink),
            fps,
            bitrate_bps,
            desired_width: std::sync::atomic::AtomicU32::new(1280),
            desired_height: std::sync::atomic::AtomicU32::new(720),
            desired_bitrate_bps: std::sync::atomic::AtomicU32::new(bitrate_bps),
            desired_fps: std::sync::atomic::AtomicU32::new(fps),
            codec: 1,
            encode_quality: false,
        }
    }

    fn test_peer() -> SocketAddr {
        "127.0.0.1:54321".parse().expect("peer address")
    }

    /// RUST-15: a view-only guest must not reach the encoder controls.
    #[test]
    fn view_only_control_cannot_change_encoder_state() {
        let flags = control_flags(30, 8_000_000);
        let view_only = ViewerAccess { view_only: true };

        handle_control(
            view_only,
            test_peer(),
            ControlEvent {
                command: CONTROL_SET_BITRATE,
                value: 1_000,
            },
            &flags,
            None,
            30,
            80_000,
        );
        assert_eq!(
            flags.desired_bitrate_bps.load(Ordering::Relaxed),
            8_000_000,
            "view-only SET_BITRATE changed the encoder target"
        );
        assert!(
            !flags.force_keyframe.load(Ordering::Relaxed),
            "view-only SET_BITRATE forced a keyframe"
        );

        handle_control(
            view_only,
            test_peer(),
            ControlEvent {
                command: CONTROL_SET_FPS,
                value: 60,
            },
            &flags,
            None,
            30,
            80_000,
        );
        assert_eq!(
            flags.desired_fps.load(Ordering::Relaxed),
            30,
            "view-only SET_FPS changed the encoder target"
        );
    }

    /// RUST-15: the operator blocked control 21 for view-only guests even
    /// though it only affects this connection's own audio stream.
    #[test]
    fn view_only_control_cannot_change_audio_state() {
        let audio_mode = AtomicU8::new(AudioMode::Off as u8);
        let applied = handle_audio_control(
            ViewerAccess { view_only: true },
            test_peer(),
            ControlEvent {
                command: CONTROL_AUDIO,
                value: 1,
            },
            &audio_mode,
            true,
            false,
        );
        assert!(!applied, "view-only CONTROL_AUDIO was applied");
        assert_eq!(
            audio_mode.load(Ordering::Relaxed),
            AudioMode::Off as u8,
            "view-only CONTROL_AUDIO changed the audio mode"
        );
    }

    /// RUST-15: the two commands a view-only guest needs for its own stream
    /// stay allowed.
    #[test]
    fn view_only_can_request_keyframe_and_capabilities() {
        let flags = control_flags(30, 8_000_000);
        handle_control(
            ViewerAccess { view_only: true },
            test_peer(),
            ControlEvent {
                command: CONTROL_REQUEST_KEYFRAME,
                value: 0,
            },
            &flags,
            None,
            30,
            80_000,
        );
        assert!(
            flags.force_keyframe.load(Ordering::Relaxed),
            "view-only REQUEST_KEYFRAME was not honoured"
        );
        assert_eq!(
            protocol::view_only_control_allowed(CONTROL_REQUEST_CAPABILITIES),
            Some(true),
            "view-only REQUEST_CAPABILITIES must stay allowed"
        );
    }

    /// RUST-15: non-view-only guests keep the old behaviour.
    #[test]
    fn non_view_only_control_still_applies() {
        let flags = control_flags(30, 8_000_000);
        let control = ViewerAccess { view_only: false };

        handle_control(
            control,
            test_peer(),
            ControlEvent {
                command: CONTROL_SET_BITRATE,
                value: 4_000,
            },
            &flags,
            None,
            30,
            80_000,
        );
        assert_eq!(flags.desired_bitrate_bps.load(Ordering::Relaxed), 4_000_000);
        assert!(flags.force_keyframe.load(Ordering::Relaxed));

        handle_control(
            control,
            test_peer(),
            ControlEvent {
                command: CONTROL_SET_FPS,
                value: 60,
            },
            &flags,
            None,
            30,
            80_000,
        );
        assert_eq!(flags.desired_fps.load(Ordering::Relaxed), 60);

        let audio_mode = AtomicU8::new(AudioMode::Off as u8);
        assert!(handle_audio_control(
            control,
            test_peer(),
            ControlEvent {
                command: CONTROL_AUDIO,
                value: 1,
            },
            &audio_mode,
            true,
            false,
        ));
        assert_eq!(audio_mode.load(Ordering::Relaxed), AudioMode::Pcm as u8);
    }

    #[test]
    fn abr_resolution_ladder_matches_720p_rungs() {
        assert_eq!(scaled_dimension(1280, 100), 1280);
        assert_eq!(scaled_dimension(1280, 75), 960);
        assert_eq!(scaled_dimension(1280, 50), 640);
        assert_eq!(scaled_dimension(720, 100), 720);
        assert_eq!(scaled_dimension(720, 75), 540);
        assert_eq!(scaled_dimension(720, 50), 360);
    }

    #[test]
    fn av1_keyframe_without_sequence_header_gets_the_cached_one() {
        let cache = Mutex::new(HashMap::new());
        let td = [0x12, 0x00];
        let seq = [0x0A, 0x03, 0xAA, 0xBB, 0xCC];
        let frame = [0x32, 0x02, 0x01, 0x02];
        let first = [td.as_slice(), seq.as_slice(), frame.as_slice()].concat();
        let bare = [td.as_slice(), frame.as_slice()].concat();

        // Nothing cached yet, so a bare keyframe is forwarded untouched.
        assert!(ensure_parameter_sets(&cache, &bare, true, 3).is_none());
        assert!(ensure_parameter_sets(&cache, &first, true, 3).is_none());
        let fixed = ensure_parameter_sets(&cache, &bare, true, 3).expect("cached header");
        assert_eq!(fixed, first);
        // Delta frames are never rewritten.
        assert!(ensure_parameter_sets(&cache, &bare, false, 3).is_none());
        // Unparseable data is passed through.
        assert!(ensure_parameter_sets(&cache, &[0x80, 0x00], true, 3).is_none());
    }

    #[test]
    fn partial_keyframe_gets_missing_parameter_sets_prepended() {
        let cache = Mutex::new(HashMap::new());
        // HEVC NAL headers: VPS=32, SPS=33, PPS=34, IDR=19.
        let vps: [u8; 6] = [0, 0, 0, 1, 0x40, 0x01];
        let sps: [u8; 6] = [0, 0, 0, 1, 0x42, 0x01];
        let pps: [u8; 6] = [0, 0, 0, 1, 0x44, 0x01];
        let idr: [u8; 6] = [0, 0, 0, 1, 0x26, 0x01];
        let full = [
            vps.as_slice(),
            sps.as_slice(),
            pps.as_slice(),
            idr.as_slice(),
        ]
        .concat();
        let partial = [vps.as_slice(), sps.as_slice(), idr.as_slice()].concat();

        assert!(ensure_parameter_sets(&cache, &full, true, 2).is_none());
        let augmented = ensure_parameter_sets(&cache, &partial, true, 2).expect("missing PPS");
        assert!(augmented.starts_with(&pps));
        assert_eq!(&augmented[pps.len()..], partial.as_slice());
    }
}
