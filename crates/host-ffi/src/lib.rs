//! UniFFI control surface for the macOS menu-bar host (plan 09-M6).
//!
//! Control only: the engine owns capture, encode, TLS and the session; nothing
//! media-shaped crosses this boundary. The Swift app implements the prompts
//! and the observer with its existing SwiftUI windows, and drives the engine
//! through the same `HostEngine` protocol the Swift host implements, so the
//! menu bar never learns which engine is running.
//!
//! The crate is macOS-only: it links the real ScreenCaptureKit/VideoToolbox
//! backends. On other platforms the library is empty and the workspace still
//! builds.
#![cfg(target_os = "macos")]
// UniFFI's generated scaffolding is FFI and uses unsafe; the hand-written code
// below does not.
#![allow(unsafe_code)]
// UniFFI methods take their arguments by value, and the config's flags mirror
// the record the Swift app builds one to one.
#![allow(clippy::needless_pass_by_value, clippy::struct_excessive_bools)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_host_engine::{
    EngineConfig, FilePrompt, HostObserver, HostPrompter, OneOffDecision, PromptFuture,
    ViewerDecision,
};
use oyna_host_macos::backend;
use oyna_host_macos::keystore;
use oyna_host_macos::prompter::PromptSwitches;

uniffi::setup_scaffolding!();

#[uniffi::export]
pub fn enable_marks(on: bool) {
    oyna_host_engine::marks::enable_marks(on);
}

#[uniffi::export]
#[must_use]
pub fn take_mark() -> u64 {
    oyna_host_engine::marks::take_mark()
}

mod viewer;

pub use viewer::{
    DiscoveredHost, ListenEvents, NearbyService, PairingChoice, PairingConfig, PairingEvents,
    PairingOutcome, RemoteListener, RemoteSession, ViewerAuth, ViewerConfig, ViewerEvents,
    ViewerFailure, ViewerMetrics, ViewerPairing, ViewerStreamInfo, ViewerThumbnail,
    cancel_pre_connect, fetch_thumbnail, pre_connect_host, probe_broadcast_services,
    resolve_nearby_hosts,
};

/// Keeps the non-blocking log writer alive for the process.
static LOG_GUARD: OnceLock<tracing_appender::non_blocking::WorkerGuard> = OnceLock::new();

/// Sends the engine's `tracing` output to
/// `~/Library/Logs/Oyna/engine.log`, beside the app's own log.
///
/// The app is a GUI process with no terminal, so without this the Rust
/// engine's session, capture and trust lines are invisible. A separate file
/// keeps the Swift `log()` writer's ordering intact; the two are read
/// together when diagnosing a session.
fn init_logging() {
    LOG_GUARD.get_or_init(|| {
        let home = std::env::var("HOME").map_or_else(|_| PathBuf::from("/tmp"), PathBuf::from);
        let logs = home.join("Library/Logs");
        let directory = logs.join("Oyna");
        let legacy = logs.join("Oyna Host");
        if !directory.exists() && legacy.exists() {
            let _ = std::fs::rename(&legacy, &directory);
        }
        let _ = std::fs::create_dir_all(&directory);
        let appender = tracing_appender::rolling::never(&directory, "engine.log");
        // The default queue preallocates 128,000 slots even with no viewers.
        // Keep room for a burst without blocking streaming on slow disk I/O.
        let (writer, guard) = tracing_appender::non_blocking::NonBlockingBuilder::default()
            .buffered_lines_limit(2048)
            .finish(appender);
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_target(true)
            .with_level(true)
            .with_writer(writer)
            .with_max_level(tracing::Level::INFO)
            .try_init();
        guard
    });
}

/// Why a control call failed.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum HostError {
    #[error("the engine is already running")]
    AlreadyRunning,
    #[error("the engine is not running")]
    NotRunning,
    #[error("device identity: {0}")]
    Device(String),
    #[error("engine: {0}")]
    Engine(String),
    #[error("internal error: {0}")]
    Internal(String),
    #[error("no scan offer is open")]
    NoScanOffer,
    /// Nobody paired is connected, so there is nobody to send files to.
    #[error("no device is connected")]
    NoViewer,
    /// Files are already on their way to the connected device.
    #[error("files are already being sent")]
    SendBusy,
}

/// What the call returned: the person's choice for a viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PromptDecision {
    Control,
    ViewOnly,
    Deny,
}

/// The person's answer to a pairing comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PairAnswer {
    /// Save the device one-to-one (Touch ID or password, then stored).
    AcceptSaved,
    /// Add the device to My Devices (Touch ID or password, then stored).
    AcceptMine,
    /// Let it in for one visit only: no unlock, nothing stored.
    AcceptOnce,
    Reject,
}

/// One file a one-off visitor asks to send (plan 13 rule 7).
#[derive(Debug, Clone, uniffi::Record)]
pub struct FilePromptInfo {
    /// Validated basename.
    pub name: String,
    /// Declared size in bytes.
    pub size: u64,
    /// `None` for an ordinary file; otherwise the full warning line, e.g.
    /// "This file can run code (installer)".
    pub warning: Option<String>,
}

/// What the host asks the app, through SwiftUI windows.
#[uniffi::export(with_foreign)]
pub trait HostPrompts: Send + Sync {
    /// A device that already authenticated asks to be served.
    fn confirm_viewer(&self, peer: String) -> PromptDecision;
    /// An unknown device asks for one-off access.
    fn ask_one_off(&self, peer: String) -> PromptDecision;
    /// After one-off access: may this device be remembered?
    fn ask_remember(&self, peer: String) -> bool;
    /// A one-off visitor asks to send these files. The list carries every
    /// name, size and the risky-type warning; `false` refuses the transfer.
    fn confirm_files(&self, peer: String, files: Vec<FilePromptInfo>) -> bool;
    /// A new device shows the same six digits and emblem; do they match?
    ///
    /// The emblem arrives ready to draw (`shapes`/`colors`), so the app does
    /// not need a second emblem implementation. Typed pairing is not exposed
    /// yet: the app compares, as it does today.
    fn pair_request(
        &self,
        peer: String,
        digits: String,
        emblem_seed: Vec<u8>,
        emblem_shapes: Vec<u8>,
        emblem_colors: Vec<u8>,
    ) -> PairAnswer;
}

/// How a viewer was let in, for the banner and the list of past sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ViewerKind {
    /// One of the owner's own devices.
    Mine,
    /// Someone else's saved device.
    Saved,
    /// A "Just this once" pairing.
    Once,
    /// A visitor let in from a prompt.
    Guest,
}

impl From<oyna_host_engine::SessionKind> for ViewerKind {
    fn from(kind: oyna_host_engine::SessionKind) -> Self {
        match kind {
            oyna_host_engine::SessionKind::Mine => Self::Mine,
            oyna_host_engine::SessionKind::Saved => Self::Saved,
            oyna_host_engine::SessionKind::Once => Self::Once,
            oyna_host_engine::SessionKind::Guest => Self::Guest,
        }
    }
}

/// Session lifecycle for the menu bar and the banner.
#[uniffi::export(with_foreign)]
pub trait HostEvents: Send + Sync {
    /// Terminal listener errors, including a port already in use at startup.
    fn host_failed(&self, message: String);
    fn session_started(&self, peer: String, can_control: bool);
    fn session_activated(&self, peer: String);
    /// Who the viewer just reported by `session_started` is: its trust
    /// record's name (`None` for a visitor), how it was let in, and its
    /// 32-byte device key (`None` for a visitor), so the device list can show
    /// that paired phone as connected now.
    fn session_identified(
        &self,
        peer: String,
        name: Option<String>,
        kind: ViewerKind,
        public_key: Option<Vec<u8>>,
    );
    fn session_ended(&self, peer: String);
    fn files_received(&self, peer: String, saved: u16, names: Vec<String>);
    /// Files this Mac sent with [`HostEngine::send_files`] arrived, or why
    /// not. `message` is one sentence that names the device.
    fn files_sent(&self, peer: String, result: SentFiles);
    fn permission_problem(&self, message: String);
}

/// How a transfer from this Mac to a device ended.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct SentFiles {
    /// Every file reached the device.
    pub delivered: bool,
    /// One sentence for the banner, such as "Sent 2 files to Abu's iPhone."
    pub message: String,
}

/// Everything the app decides that the engine needs.
#[derive(Debug, Clone, uniffi::Record)]
pub struct HostConfig {
    pub port: u16,
    /// The shared identity directory (`--device-dir`).
    pub device_dir: String,
    pub instance_name: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: u32,
    pub max_viewers: u32,
    pub require_consent: bool,
    pub view_only: bool,
    pub opus: bool,
    pub audio_bitrate_kbps: u32,
    pub audio_redundancy: u8,
    pub encode_quality: bool,
    pub log_input: bool,
}

/// What the menu bar reads.
#[derive(Debug, Clone, uniffi::Record)]
pub struct HostStatus {
    pub running: bool,
    pub port: u16,
    pub viewers: u32,
    pub paused: bool,
    pub error: Option<String>,
}

/// One trusted device, for the Trusted Devices window.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DeviceInfo {
    pub name: String,
    pub platform: String,
    pub permissions: String,
}

/// A QR code a shell draws, one byte per module.
///
/// `modules` is row-major and `width * width` long; `1` is a dark module and `0`
/// a light one. The shell adds the quiet zone, because how much white space a
/// code needs depends on the surface it is drawn on.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QrCode {
    /// Modules per side.
    pub width: u32,
    /// Row-major modules, `width * width` of them.
    pub modules: Vec<u8>,
}

impl QrCode {
    fn from_matrix(matrix: oyna_core::QrMatrix) -> Self {
        Self {
            width: matrix.width,
            modules: matrix.modules.into_iter().map(u8::from).collect(),
        }
    }
}

/// The addresses a phone could reach this host on, as `ip:port`.
///
/// Loopback is dropped: a phone that scanned the code cannot reach it, and a
/// code that lists it only wastes a connection attempt. IPv6 is dropped too,
/// because the scan payload's address list is comma-separated and a bare IPv6
/// literal is ambiguous in it.
fn local_addresses(port: u16) -> Vec<String> {
    let mut addresses: Vec<String> = oyna_bonjour_discovery::get_local_ip_set()
        .into_iter()
        .filter(|ip| ip.is_ipv4() && !ip.is_loopback())
        .map(|ip| format!("{ip}:{port}"))
        .collect();
    addresses.sort();
    addresses
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct PromptBridge {
    foreign: Arc<dyn HostPrompts>,
}

impl HostPrompter for PromptBridge {
    fn confirm_viewer(&self, peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        let foreign = Arc::clone(&self.foreign);
        let peer = peer.to_string();
        Box::pin(async move {
            // The foreign method opens a window and blocks; keep it off the
            // engine's worker.
            let answer = tokio::task::spawn_blocking(move || foreign.confirm_viewer(peer))
                .await
                .unwrap_or(PromptDecision::Deny);
            match answer {
                PromptDecision::Control => ViewerDecision::Control,
                PromptDecision::ViewOnly => ViewerDecision::ViewOnly,
                PromptDecision::Deny => ViewerDecision::Deny,
            }
        })
    }

    fn ask_one_off(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        self.ask_visitor(peer, None, false)
    }

    fn confirm_files(&self, peer: SocketAddr, files: &[FilePrompt]) -> PromptFuture<'_, bool> {
        let foreign = Arc::clone(&self.foreign);
        let peer = peer.to_string();
        let files: Vec<FilePromptInfo> = files
            .iter()
            .map(|file| FilePromptInfo {
                name: file.name.clone(),
                size: file.size,
                warning: file.warning(),
            })
            .collect();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || foreign.confirm_files(peer, files))
                .await
                .unwrap_or(false)
        })
    }

    fn ask_remember(&self, peer: SocketAddr) -> PromptFuture<'_, bool> {
        self.ask_remember_visitor(peer, None)
    }

    // The app shows `peer` as the asker's name in its windows, so a visitor
    // that gave a name gets "“Abu's iPhone” (192.168.1.20)" there: the
    // quotes mark it as the device's own claim, and the address stays.
    fn ask_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
        _controller_only: bool,
    ) -> PromptFuture<'_, OneOffDecision> {
        let foreign = Arc::clone(&self.foreign);
        let label = oyna_host_engine::visitor_label(peer, name.as_deref());
        Box::pin(async move {
            let answer = tokio::task::spawn_blocking(move || foreign.ask_one_off(label))
                .await
                .unwrap_or(PromptDecision::Deny);
            match answer {
                PromptDecision::Control => OneOffDecision::Control,
                PromptDecision::ViewOnly => OneOffDecision::ViewOnly,
                PromptDecision::Deny => OneOffDecision::Deny,
            }
        })
    }

    fn ask_remember_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
    ) -> PromptFuture<'_, bool> {
        let foreign = Arc::clone(&self.foreign);
        let label = oyna_host_engine::visitor_label(peer, name.as_deref());
        Box::pin(async move {
            tokio::task::spawn_blocking(move || foreign.ask_remember(label))
                .await
                .unwrap_or(false)
        })
    }
}

impl PairingPrompt for PromptBridge {
    fn confirm(&self, request: PairingRequest) -> PromptFuture<'_, PairingAnswer> {
        let foreign = Arc::clone(&self.foreign);
        Box::pin(async move {
            let answer = tokio::task::spawn_blocking(move || {
                let emblem = oyna_core::Emblem::from_seed(&request.emblem_seed);
                foreign.pair_request(
                    request.peer_name,
                    request.digits,
                    request.emblem_seed.to_vec(),
                    emblem.shapes.to_vec(),
                    emblem.colors.to_vec(),
                )
            })
            .await
            .unwrap_or(PairAnswer::Reject);
            match answer {
                PairAnswer::AcceptSaved => PairingAnswer::Accept(oyna_core::PairingTier::Saved),
                PairAnswer::AcceptMine => PairingAnswer::Accept(oyna_core::PairingTier::Mine),
                PairAnswer::AcceptOnce => PairingAnswer::Accept(oyna_core::PairingTier::Once),
                PairAnswer::Reject => PairingAnswer::Reject,
            }
        })
    }
}

struct EventBridge {
    foreign: Arc<dyn HostEvents>,
    viewers: Arc<AtomicUsize>,
    /// The device files were last sent to, for the result sentence.
    send_target: Arc<Mutex<String>>,
}

impl HostObserver for EventBridge {
    fn session_started(&self, peer: SocketAddr, can_control: bool) {
        self.viewers.fetch_add(1, Ordering::Relaxed);
        self.foreign.session_started(peer.to_string(), can_control);
    }

    fn session_activated(&self, peer: SocketAddr) {
        self.foreign.session_activated(peer.to_string());
    }

    fn session_identified(&self, peer: SocketAddr, viewer: &oyna_host_engine::ViewerLabel) {
        self.foreign.session_identified(
            peer.to_string(),
            viewer.name.clone(),
            viewer.kind.into(),
            viewer.public_key.map(|key| key.to_vec()),
        );
    }

    fn session_ended(&self, peer: SocketAddr) {
        // Saturating: an observer that missed a start must not wrap the count.
        let _ = self
            .viewers
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                Some(current.saturating_sub(1))
            });
        self.foreign.session_ended(peer.to_string());
    }

    fn files_received(&self, peer: SocketAddr, saved: u16, names: &[String]) {
        self.foreign
            .files_received(peer.to_string(), saved, names.to_vec());
    }

    fn files_sent(&self, peer: SocketAddr, outcome: &oyna_host_engine::SendFilesOutcome) {
        let device = lock(&self.send_target).clone();
        let device = if device.is_empty() {
            "The device".to_owned()
        } else {
            device
        };
        self.foreign.files_sent(
            peer.to_string(),
            SentFiles {
                delivered: outcome.delivered(),
                message: outcome.sentence(&device),
            },
        );
    }

    fn permission_problem(&self, message: &str) {
        self.foreign.permission_problem(message.to_owned());
    }
}

#[derive(Debug)]
struct Running {
    shutdown: tokio::sync::watch::Sender<bool>,
    acceptor: Arc<HostAcceptor>,
    coordinator: Arc<oyna_host_engine::SessionCoordinator>,
    runtime: Arc<DeviceRuntime>,
    port: u16,
}

/// The engine handle the menu-bar app owns.
#[derive(Debug, uniffi::Object)]
pub struct HostEngine {
    inner: Mutex<Option<Running>>,
    viewers: Arc<AtomicUsize>,
    /// Shared with the capture and audio backends.
    paused: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    send_target: Arc<Mutex<String>>,
}

#[uniffi::export]
impl HostEngine {
    #[uniffi::constructor]
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(None),
            viewers: Arc::new(AtomicUsize::new(0)),
            paused: Arc::new(AtomicBool::new(false)),
            last_error: Arc::new(Mutex::new(None)),
            send_target: Arc::new(Mutex::new(String::new())),
        })
    }

    /// Offers files to the connected device, which saves them where its owner
    /// finds them (Files on iPhone, Downloads on Android).
    ///
    /// Returns the device's name for "Sending to …"; the result arrives later
    /// through [`HostEvents::files_sent`].
    ///
    /// # Errors
    ///
    /// [`HostError::NoViewer`] when no paired device is connected, and
    /// [`HostError::SendBusy`] while files are already on their way.
    pub fn send_files(&self, paths: Vec<String>) -> Result<String, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let paths = paths.into_iter().map(PathBuf::from).collect();
        match running.coordinator.send_files(paths) {
            Ok(name) => {
                (*lock(&self.send_target)).clone_from(&name);
                Ok(name)
            }
            Err(oyna_host_engine::SendFilesError::NoSession) => Err(HostError::NoViewer),
            Err(oyna_host_engine::SendFilesError::Busy) => Err(HostError::SendBusy),
        }
    }

    /// Opens the shared identity and starts serving. Returns once the listener
    /// thread is up, not when the first viewer arrives.
    pub fn start(
        &self,
        config: HostConfig,
        prompts: Arc<dyn HostPrompts>,
        events: Arc<dyn HostEvents>,
    ) -> Result<(), HostError> {
        init_logging();
        let mut inner = lock(&self.inner);
        if inner.is_some() {
            return Err(HostError::AlreadyRunning);
        }

        // Development rigs set OYNA_FILE_KEYSTORE=1 (or the app default
        // `oyna.fileKeystore`) so reopening the identity does not ask for the
        // login Keychain password on every rebuild. Production keeps the
        // Keychain; the first start in file mode migrates the key once.
        // The viewer role opens the same directory; sharing one runtime keeps
        // the trust file written by a single instance.
        let (runtime, source) =
            viewer::shared_runtime(Path::new(&config.device_dir), &config.instance_name)
                .map_err(HostError::Device)?;
        tracing::info!(store = source.name(), "opened the device identity");
        let acceptor = Arc::new(HostAcceptor::new(
            Arc::clone(&runtime),
            None,
            Arc::new(PromptBridge {
                foreign: Arc::clone(&prompts),
            }),
        ));

        let (display, audio) = backend::real_media_with_pause(
            false,
            0.72,
            config.monitor as usize,
            true,
            Some(Arc::clone(&self.paused)),
        );
        let input = backend::real_input(config.monitor as usize);
        let mut backends = backend::mac_backends_with_audio(
            display,
            input,
            Some(audio),
            PromptSwitches::default(),
        );
        backends.prompter = Arc::new(PromptBridge { foreign: prompts }) as Arc<dyn HostPrompter>;
        backends.observer = Arc::new(EventBridge {
            foreign: Arc::clone(&events),
            viewers: Arc::clone(&self.viewers),
            send_target: Arc::clone(&self.send_target),
        }) as Arc<dyn HostObserver>;
        let coordinator = Arc::new(oyna_host_engine::SessionCoordinator::new());
        backends.coordinator = Some(Arc::clone(&coordinator));

        let engine = EngineConfig {
            bind: "0.0.0.0".to_owned(),
            port: config.port,
            fps: config.fps,
            bitrate_kbps: config.bitrate_kbps,
            monitor: config.monitor as usize,
            max_viewers: config.max_viewers as usize,
            require_consent: config.require_consent,
            view_only: config.view_only,
            headless: false,
            opus: config.opus,
            audio_bitrate_kbps: config.audio_bitrate_kbps,
            audio_redundancy: config.audio_redundancy,
            encode_quality: config.encode_quality,
            log_input: config.log_input,
            pairing_key_file: None,
            device: Some(Arc::clone(&acceptor)),
            approvals: None,
            instance_name: config.instance_name.clone(),
            platform: "macos".to_owned(),
        };

        let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
        let last_error = Arc::clone(&self.last_error);
        let viewers = Arc::clone(&self.viewers);
        *lock(&self.last_error) = None;
        self.paused.store(false, Ordering::Relaxed);
        viewers.store(0, Ordering::Relaxed);

        std::thread::Builder::new()
            .name("oyna.host.engine".to_owned())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|error| format!("tokio runtime: {error}"))
                    .and_then(|runtime| {
                        runtime.block_on(oyna_host_engine::run_with_shutdown(
                            engine,
                            backends,
                            shutdown_rx,
                        ))
                    });
                viewers.store(0, Ordering::Relaxed);
                if let Err(message) = result {
                    *lock(&last_error) = Some(message.clone());
                    events.host_failed(message);
                }
            })
            .map_err(|error| HostError::Engine(format!("engine thread: {error}")))?;

        *inner = Some(Running {
            shutdown,
            acceptor,
            coordinator,
            runtime,
            port: config.port,
        });
        Ok(())
    }

    /// Stops the listener. Sessions end; the thread exits on its own, so the
    /// caller (the menu bar) never waits on a wedged capture.
    pub fn stop(&self) {
        let running = lock(&self.inner).take();
        if let Some(running) = running {
            let _ = running.shutdown.send(true);
            self.viewers.store(0, Ordering::Relaxed);
            self.paused.store(false, Ordering::Relaxed);
        }
    }

    /// Freezes the picture and mutes audio without ending sessions.
    ///
    /// Capture and audio drop frames before encoding while set, so viewers keep
    /// the last frame and the CPU is not spent encoding frames nobody sees.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    #[must_use]
    pub fn status(&self) -> HostStatus {
        let inner = lock(&self.inner);
        let error = lock(&self.last_error).clone();
        HostStatus {
            running: inner.is_some() && error.is_none(),
            port: inner.as_ref().map_or(0, |running| running.port),
            viewers: u32::try_from(self.viewers.load(Ordering::Relaxed)).unwrap_or(u32::MAX),
            paused: self.paused.load(Ordering::Relaxed),
            error,
        }
    }

    /// Opens a two-minute comparison offer, the same as `--pair-device`.
    pub fn open_pairing_offer(&self) -> Result<(), HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        running.acceptor.open_pairing_offer();
        Ok(())
    }

    #[must_use]
    pub fn pairing_offer_open(&self) -> bool {
        lock(&self.inner)
            .as_ref()
            .is_some_and(|running| running.acceptor.pairing_offer_open())
    }

    /// Opens a scan offer and returns the QR code to draw.
    ///
    /// A second way to pair beside the six digits: a phone that scans the code
    /// proves it holds the offer's secret, so nobody compares anything by eye.
    /// The offer is kept, because its secret is what the host verifies the
    /// phone's proof against.
    pub fn open_scan_offer(&self) -> Result<QrCode, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let payload = running
            .acceptor
            .open_scan_offer(local_addresses(running.port), None)
            .map_err(|error| HostError::Device(error.to_string()))?;
        let matrix = payload
            .qr(None)
            .map_err(|error| HostError::Device(error.to_string()))?;
        Ok(QrCode::from_matrix(matrix))
    }

    /// The QR code for the scan offer that is open, if one is.
    ///
    /// A shell calls this on a timer: the offer rotates every 30 s, and a code
    /// that has rotated is a code a phone would refuse.
    pub fn scan_offer_qr(&self) -> Result<QrCode, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let payload = running
            .acceptor
            .current_scan_payload()
            .ok_or(HostError::NoScanOffer)?;
        let matrix = payload
            .qr(None)
            .map_err(|error| HostError::Device(error.to_string()))?;
        Ok(QrCode::from_matrix(matrix))
    }

    /// Closes the scan offer, so a code already on screen stops working.
    pub fn close_scan_offer(&self) {
        if let Some(running) = lock(&self.inner).as_ref() {
            running.acceptor.close_scan_offer();
        }
    }

    /// The trusted devices, for the Trusted Devices window.
    pub fn list_devices(&self) -> Result<Vec<DeviceInfo>, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let devices = keystore::list_devices(&running.runtime).map_err(HostError::Device)?;
        Ok(devices
            .into_iter()
            .map(|device| DeviceInfo {
                name: device.name,
                platform: format!("{:?}", device.platform),
                permissions: format!("{:?}", device.permissions),
            })
            .collect())
    }

    /// This Mac's Ed25519 public key while the engine runs (plan 02).
    #[must_use]
    pub fn public_key(&self) -> Option<Vec<u8>> {
        lock(&self.inner)
            .as_ref()
            .map(|running| running.runtime.identity().public_key().to_vec())
    }

    /// This Mac's advertising key while the engine runs (plan 02).
    ///
    /// Secret: it goes only into a trusted-device session and the login-window
    /// helper, never into a log.
    #[must_use]
    pub fn advertising_key(&self) -> Option<Vec<u8>> {
        lock(&self.inner)
            .as_ref()
            .map(|running| running.runtime.advertising_key().as_bytes().to_vec())
    }

    /// Trusts a device this Mac paired locally (the login-window helper),
    /// without a network handshake. Asks for the platform unlock.
    pub fn add_local_sibling(&self, peer_key: Vec<u8>, name: String) -> Result<(), HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let key: [u8; 32] = peer_key
            .try_into()
            .map_err(|_| HostError::Device("a device key is 32 bytes".to_owned()))?;
        running
            .runtime
            .add_local_sibling(key, &name, oyna_core::Platform::MacOs)
            .map_err(|error| HostError::Device(error.to_string()))?;
        Ok(())
    }

    /// Removes a device while the host runs: a Saved one is dropped, one of
    /// My Devices is revoked, and a session it has open ends within a second.
    /// Returns `false` when the running host did not trust it.
    ///
    /// Use this, not a second store handle, while the engine runs: the engine
    /// keeps its own copy of the trust store, so a change made beside it was
    /// ignored and later written over.
    pub fn forget_device(&self, public_key: Vec<u8>) -> Result<bool, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let key: [u8; 32] = public_key
            .try_into()
            .map_err(|_| HostError::Device("a device key is 32 bytes".to_owned()))?;
        running
            .runtime
            .forget(&key)
            .map_err(|error| HostError::Device(error.to_string()))
    }

    /// Changes what a trusted device may do while the host runs: `bits` is
    /// view 1, control 2, clipboard 4, files 8. Applies from the device's next
    /// session. Returns `false` when the running host does not trust it.
    ///
    /// Like [`Self::forget_device`], use this rather than a second store
    /// handle while the engine runs, or the engine never sees the change and
    /// later writes over it.
    pub fn set_device_permissions(&self, public_key: Vec<u8>, bits: u8) -> Result<bool, HostError> {
        let permissions = oyna_core::Permissions::from_bits(bits)
            .ok_or_else(|| HostError::Device("unknown permission bits".to_owned()))?;
        self.edit_trusted(public_key, |trust, key| {
            trust.set_permissions(key, permissions)
        })
    }

    /// Sets whether the host asks each time this device connects. Returns
    /// `false` when the running host does not trust it.
    pub fn set_device_ask_each_time(
        &self,
        public_key: Vec<u8>,
        ask: bool,
    ) -> Result<bool, HostError> {
        self.edit_trusted(public_key, |trust, key| trust.set_ask_each_time(key, ask))
    }

    /// Sets or clears the local nickname for a device. Returns `false` when
    /// the running host does not trust it.
    pub fn set_device_nickname(
        &self,
        public_key: Vec<u8>,
        nickname: Option<String>,
    ) -> Result<bool, HostError> {
        self.edit_trusted(public_key, |trust, key| trust.set_nickname(key, nickname))
    }

    /// Revokes a trusted device by name.
    pub fn revoke_device(&self, name: String) -> Result<(), HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        keystore::revoke_device(&running.runtime, &name).map_err(HostError::Device)?;
        Ok(())
    }
}

impl HostEngine {
    /// Runs `edit` on the running host's own trust store. `Ok(false)` when
    /// the device is not trusted there.
    fn edit_trusted(
        &self,
        public_key: Vec<u8>,
        edit: impl FnOnce(&mut oyna_core::TrustStore, &[u8; 32]) -> Result<(), oyna_core::TrustError>,
    ) -> Result<bool, HostError> {
        let inner = lock(&self.inner);
        let running = inner.as_ref().ok_or(HostError::NotRunning)?;
        let key: [u8; 32] = public_key
            .try_into()
            .map_err(|_| HostError::Device("a device key is 32 bytes".to_owned()))?;
        let mut trust = running
            .runtime
            .trust()
            .lock()
            .map_err(|_| HostError::Device("the trust store lock is poisoned".to_owned()))?;
        match edit(&mut trust, &key) {
            Ok(()) => Ok(true),
            Err(oyna_core::TrustError::UnknownDevice) => Ok(false),
            Err(error) => Err(HostError::Device(error.to_string())),
        }
    }
}

/// The pair-offer lifetime the app shows in its countdown.
#[must_use]
pub fn pairing_offer_seconds() -> u64 {
    // `HostAcceptor` owns the two-minute window; this keeps the app's label in
    // one place with the Rust side.
    Duration::from_secs(120).as_secs()
}
