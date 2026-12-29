//! OynaStream Windows host: the shared engine configured with this machine's
//! backends.
//!
//! Everything protocol-shaped — admission, the OYN1 session, OYN2 media, ABR,
//! capabilities — lives in `oyna-host-engine`. This module keeps the
//! command-line surface `oyna-win-host`, the Tauri app and the examples pass
//! in, and translates it into an [`EngineConfig`] plus the Windows backends
//! from [`crate::backend`].

use std::sync::Arc;

use oyna_device::HostAcceptor;
use oyna_host_engine::{Backends, EngineConfig, HostObserver, NoopObserver};

use crate::backend::{
    WindowsAdvertiser, WindowsAudio, WindowsClipboard, WindowsClock, WindowsDisplay, WindowsInput,
    WindowsPrompter,
};

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // independent command-line switches
pub struct HostArgs {
    pub bind: String,
    pub port: u16,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: usize,
    pub log_input: bool,
    pub pairing_key_file: Option<String>,
    /// Device identity and trust: viewers that paired by comparing codes, and
    /// old long-code viewers that upgrade. Built with [`crate::device::build_acceptor`].
    pub device: Option<Arc<HostAcceptor>>,
    /// Offer Opus audio when the encoder is available (`--no-opus` clears it).
    pub opus: bool,
    /// Target audio bitrate in kbps (default 128).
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
    /// No screen at this host: one-off requests go to the owner's other
    /// devices for a signed approval (`--headless`).
    pub headless: bool,
    /// Live approval delivery for a headless host.
    pub approvals: Option<Arc<oyna_device::ApprovalHub>>,
    /// What to do about the viewer's screen.
    pub match_screen: MatchScreenRequest,
    /// Whether the person has already been told that matching blanks this PC's
    /// screen. The WinUI sheet sets it after asking; the CLI flag sets it too.
    pub match_confirmed: bool,
    /// Human-readable device name advertised via mDNS (defaults to `COMPUTERNAME`).
    pub instance_name: Option<String>,
}

/// What the caller asked for about the viewer's screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MatchScreenRequest {
    /// Use this PC's display as it is.
    #[default]
    Off,
    /// Match whatever the viewer's screen turns out to be, when a viewer
    /// connects. This is what the WinUI switch sends.
    Viewer,
    /// Match this mode, whatever the viewer's screen is. For the CLI, and for
    /// testing a mode the viewer did not ask for.
    Mode(crate::match_screen::ScreenMode),
}

impl Default for HostArgs {
    fn default() -> Self {
        Self {
            bind: "0.0.0.0".to_string(),
            port: oyna_policy::DEFAULT_PORT,
            fps: 120,
            bitrate_kbps: 80_000,
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            device: None,
            opus: true,
            audio_bitrate_kbps: oyna_host_engine::opus::DEFAULT_BITRATE_KBPS,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: false,
            headless: false,
            approvals: None,
            match_screen: MatchScreenRequest::Off,
            match_confirmed: false,
            instance_name: None,
        }
    }
}

pub async fn run(args: HostArgs) -> Result<(), String> {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    run_with_shutdown(args, rx).await
}

pub async fn run_with_shutdown(
    args: HostArgs,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    run_with_shutdown_observer(args, shutdown_rx, Arc::new(NoopObserver)).await
}

/// Like [`run_with_shutdown`], with an observer the caller supplies.
///
/// The WinUI shell uses this to show how many viewers are connected while it
/// is sharing this PC; the CLI keeps [`NoopObserver`].
pub async fn run_with_shutdown_observer(
    args: HostArgs,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    observer: Arc<dyn HostObserver>,
) -> Result<(), String> {
    run_with_shutdown_observer_and_coordinator(args, shutdown_rx, observer, None).await
}

/// Like [`run_with_shutdown_observer`], with the shell's session coordinator,
/// so "Send files…" in the WinUI app reaches the device that is connected.
pub async fn run_with_shutdown_observer_and_coordinator(
    args: HostArgs,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    observer: Arc<dyn HostObserver>,
    coordinator: Option<Arc<oyna_host_engine::SessionCoordinator>>,
) -> Result<(), String> {
    // A previous run that died mid-session left the displays changed. Put them
    // back before anything else, so the person is not looking at a dark screen
    // while the host starts.
    crate::topology::recover_at_start();

    let _wifi_guard = oyna_transport::wifi_windows::enable_media_streaming_mode();

    let mut config = engine_config(&args);
    // The display configuration and the store outlive the session, because the
    // guard that puts the displays back borrows them.
    let display_config = crate::topology::WindowsDisplayConfig;
    let store = crate::topology::default_store();
    let matched = start_matched_session(&args, display_config, store, &mut config);

    let result = oyna_host_engine::run_with_shutdown(
        config,
        Backends {
            coordinator,
            ..windows_backends(observer, display_selector(&args))
        },
        shutdown_rx,
    )
    .await;

    // Dropped before returning rather than at the end of the scope, so the
    // displays are back by the time the caller sees the result.
    drop(matched);
    result
}

/// How long to wait for Windows to bring a new display up: 50 × 100 ms.
const ACTIVATION_ATTEMPTS: u32 = 50;
const ACTIVATION_PAUSE: std::time::Duration = std::time::Duration::from_millis(100);

/// Starts a session that matches the viewer's screen, if the person asked for
/// one and it would gain anything.
///
/// Returns the session, which must be kept alive for as long as the host runs:
/// dropping it puts the displays back. `config.monitor` is pointed at the
/// virtual display, so the capture pipeline reads the screen the viewer is
/// actually watching.
fn start_matched_session(
    args: &HostArgs,
    display_config: crate::topology::WindowsDisplayConfig,
    store: crate::topology::TopologyStore,
    config: &mut EngineConfig,
) -> Option<
    crate::matched_session::MatchedSession<
        crate::virtual_display::DriverHandle,
        crate::topology::WindowsDisplayConfig,
    >,
> {
    use crate::match_screen::{MatchChoiceStore, MatchDecision, decide};

    // `Viewer` is decided per session, from the screen the viewer turns out to
    // have, so it is handled by the selector rather than here.
    let MatchScreenRequest::Mode(viewer) = args.match_screen else {
        return None;
    };

    let Some(host) = current_mode(&display_config) else {
        tracing::warn!(
            "the display configuration could not be read, so the viewer's screen cannot be matched"
        );
        return None;
    };

    let driver = match crate::virtual_display::DriverHandle::open() {
        Ok(driver) => Some(driver),
        Err(error) => {
            tracing::info!(%error, "the virtual display driver is not available");
            None
        }
    };

    let mut choice = MatchChoiceStore::new(MatchChoiceStore::default_path()).load();
    if args.match_confirmed {
        choice.confirmed = true;
    }

    match decide(choice, viewer, host, driver.is_some()) {
        MatchDecision::Match => {}
        MatchDecision::Ask => {
            tracing::info!(
                %viewer,
                %host,
                "matching the viewer's screen needs a first-time confirmation; using this PC's display"
            );
            return None;
        }
        MatchDecision::LeaveAlone(reason) => {
            tracing::info!(
                reason = reason.explanation(),
                %viewer,
                %host,
                "not matching the viewer's screen"
            );
            return None;
        }
    }

    let driver = driver?;
    let request = crate::virtual_display::OynaIddAddMonitor::new(
        viewer.width,
        viewer.height,
        viewer.refresh_millihz,
        0,
        1,
    );

    match crate::matched_session::MatchedSession::start(
        driver,
        display_config,
        store,
        request,
        ACTIVATION_ATTEMPTS,
        || std::thread::sleep(ACTIVATION_PAUSE),
        crate::virtual_display::monitors,
    ) {
        Ok(session) => {
            config.monitor = session.monitor();
            tracing::info!(
                monitor = session.monitor(),
                target_id = session.target_id(),
                %viewer,
                "matching the viewer's screen; this PC's own screen is dark for the session"
            );
            Some(session)
        }
        Err(error) => {
            tracing::warn!(
                %error,
                "could not match the viewer's screen; using this PC's display"
            );
            None
        }
    }
}

/// The selector a host with this request should use, if any.
///
/// `Mode` is decided once at startup by [`start_matched_session`], so it needs
/// no selector. `Viewer` is decided per session, from the screen the viewer
/// turns out to have.
fn display_selector(args: &HostArgs) -> Option<Arc<dyn oyna_host_engine::DisplaySelector>> {
    match args.match_screen {
        MatchScreenRequest::Viewer => Some(Arc::new(MatchedDisplays::new(args.match_confirmed))),
        MatchScreenRequest::Off | MatchScreenRequest::Mode(_) => None,
    }
}

/// Makes a display shaped like the viewer's, for the length of one session.
///
/// The decision is made per session rather than at startup, because it depends
/// on the screen the viewer turns out to have. The lease it returns is the
/// matched session: dropping it puts the displays back.
struct MatchedDisplays {
    /// Whether the person has already been told that matching blanks this PC's
    /// screen. The WinUI sheet sets it after asking.
    confirmed: bool,
    /// Whether a session is already matching.
    ///
    /// Only one can: a second matched session would isolate its own display and
    /// blank the first one's capture, so the second viewer is served on this
    /// PC's display instead.
    matching: Arc<std::sync::atomic::AtomicBool>,
}

impl MatchedDisplays {
    fn new(confirmed: bool) -> Self {
        Self {
            confirmed,
            matching: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl oyna_host_engine::DisplaySelector for MatchedDisplays {
    fn select(
        &self,
        viewer: oyna_host_engine::ViewerScreen,
    ) -> Result<Box<dyn oyna_host_engine::DisplayLease>, String> {
        use crate::match_screen::{MatchChoiceStore, MatchDecision, ScreenMode, decide};

        let viewer = ScreenMode::new(viewer.width, viewer.height, viewer.refresh_millihz);
        let host = current_mode(&crate::topology::WindowsDisplayConfig)
            .ok_or_else(|| "the display configuration could not be read".to_string())?;
        let driver = crate::virtual_display::DriverHandle::open()
            .map_err(|error| format!("the virtual display driver is not available: {error}"))?;

        let mut choice = MatchChoiceStore::new(MatchChoiceStore::default_path()).load();
        if self.confirmed {
            choice.confirmed = true;
        }

        match decide(choice, viewer, host, true) {
            MatchDecision::Match => {}
            // A session cannot ask: the sheet is a window, and this runs inside
            // the engine. A host that cannot ask does not blank the screen.
            MatchDecision::Ask => {
                return Err(format!(
                    "matching {viewer} would blank this PC's screen, and a session cannot ask"
                ));
            }
            MatchDecision::LeaveAlone(reason) => return Err(reason.explanation().to_string()),
        }

        if self
            .matching
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return Err("another session is already matching the viewer's screen".to_string());
        }

        let request = crate::virtual_display::OynaIddAddMonitor::new(
            viewer.width,
            viewer.height,
            viewer.refresh_millihz,
            0,
            1,
        );
        let session = match crate::matched_session::MatchedSession::start(
            driver,
            crate::topology::WindowsDisplayConfig,
            crate::topology::default_store(),
            request,
            ACTIVATION_ATTEMPTS,
            || std::thread::sleep(ACTIVATION_PAUSE),
            crate::virtual_display::monitors,
        ) {
            Ok(session) => session,
            Err(error) => {
                self.matching
                    .store(false, std::sync::atomic::Ordering::Release);
                return Err(error.to_string());
            }
        };

        tracing::info!(
            monitor = session.monitor(),
            target_id = session.target_id(),
            %viewer,
            "matching the viewer's screen; this PC's own screen is dark for the session"
        );
        Ok(Box::new(MatchedLease {
            session: Some(session),
            matching: Arc::clone(&self.matching),
        }))
    }
}

/// A matched session that also gives up the one-at-a-time claim when it ends.
struct MatchedLease {
    /// Taken in `drop` so the displays are back before the next session is
    /// allowed to match.
    session: Option<
        crate::matched_session::MatchedSession<
            crate::virtual_display::DriverHandle,
            crate::topology::WindowsDisplayConfig,
        >,
    >,
    matching: Arc<std::sync::atomic::AtomicBool>,
}

impl oyna_host_engine::DisplayLease for MatchedLease {
    fn monitor(&self) -> usize {
        self.session
            .as_ref()
            .map_or(0, crate::matched_session::MatchedSession::monitor)
    }
}

impl Drop for MatchedLease {
    fn drop(&mut self) {
        // The session restores the topology as it drops, so it has to go first:
        // releasing the claim before the displays are back would let the next
        // session start matching against a half-restored machine.
        drop(self.session.take());
        self.matching
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The mode this PC's own display is running, as the topology reports it.
fn current_mode(
    config: &impl crate::topology::DisplayConfig,
) -> Option<crate::match_screen::ScreenMode> {
    let topology = config.capture().ok()?;
    let path = topology.active().next()?;
    Some(crate::match_screen::ScreenMode::new(
        path.width,
        path.height,
        path.refresh_millihz,
    ))
}

/// Dials out to a remote panel or viewer and serves this PC's screen (Phase 2 D1).
pub async fn cast_to(target: std::net::SocketAddr, args: HostArgs) -> Result<(), String> {
    cast_to_observer(target, args, Arc::new(NoopObserver)).await
}

/// Like [`cast_to`], with a shutdown receiver.
pub async fn cast_to_with_shutdown(
    target: std::net::SocketAddr,
    args: HostArgs,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    cast_to_observer_with_shutdown(target, args, Arc::new(NoopObserver), shutdown_rx).await
}

/// Like [`cast_to`], with an observer the caller supplies.
pub async fn cast_to_observer(
    target: std::net::SocketAddr,
    args: HostArgs,
    observer: Arc<dyn HostObserver>,
) -> Result<(), String> {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    cast_to_observer_with_shutdown(target, args, observer, rx).await
}

/// Like [`cast_to_observer`], with a shutdown receiver.
pub async fn cast_to_observer_with_shutdown(
    target: std::net::SocketAddr,
    args: HostArgs,
    observer: Arc<dyn HostObserver>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let _wifi_guard = oyna_transport::wifi_windows::enable_media_streaming_mode();
    let config = Arc::new(engine_config(&args));
    let backends = Arc::new(windows_backends(observer, display_selector(&args)));
    oyna_host_engine::dial_and_serve_with_shutdown(target, config, backends, shutdown_rx).await
}

/// The Windows implementations of every backend the engine needs.
fn windows_backends(
    observer: Arc<dyn HostObserver>,
    display_selector: Option<Arc<dyn oyna_host_engine::DisplaySelector>>,
) -> Backends {
    WindowsDisplay::prepare();
    Backends {
        display: Arc::new(WindowsDisplay),
        input: Arc::new(WindowsInput),
        // Phase 3 plan 04 M2: the ViGEmBus sink. When the driver is missing
        // the sink refuses every attach, so the host advertises no `gamepad`
        // capability and a viewer never attaches a pad nothing would inject.
        gamepads: oyna_host_engine::gamepads_from(&crate::gamepad::WindowsGamepads),
        audio: Some(Arc::new(WindowsAudio)),
        audio_mute: Some(Arc::new(crate::audio_output::WindowsAudioOutputMute::new())),
        clipboard: Arc::new(WindowsClipboard),
        // Plan 06 M6: `%USERPROFILE%\Downloads\Oyna`, written with
        // `CREATE_NEW` + `FILE_FLAG_OPEN_REPARSE_POINT` and marked with the
        // Mark of the Web. Advertised only when the folder can be opened.
        files: crate::files::WindowsFileSinks::advertised(),
        advertiser: Some(Arc::new(WindowsAdvertiser::new())),
        clock: Arc::new(WindowsClock),
        prompter: Arc::new(WindowsPrompter),
        observer,
        // Plan 17 WK1 is the Mac host's; Windows keeps its current sleep
        // behaviour. Wake-on-LAN for Windows hosts (Phase 2 Track B).
        power: None,
        wake: Some(Arc::new(crate::wake::WindowsWake)),
        permissions: None,
        fullscreen: Some(Arc::new(crate::fullscreen::WindowsFullscreen)),
        display_selector,
        // Plan 07 M6: the viewer locks the pointer when a game takes the mouse.
        cursor: Some(Arc::new(crate::cursor::WindowsCursor)),
        drops: None,
        coordinator: None,
    }
}

fn engine_config(args: &HostArgs) -> EngineConfig {
    EngineConfig {
        bind: args.bind.clone(),
        port: args.port,
        fps: args.fps,
        bitrate_kbps: args.bitrate_kbps,
        monitor: args.monitor,
        max_viewers: args.max_viewers,
        require_consent: args.require_consent,
        view_only: args.view_only,
        headless: args.headless,
        opus: args.opus,
        audio_bitrate_kbps: args.audio_bitrate_kbps,
        audio_redundancy: args.audio_redundancy,
        encode_quality: args.encode_quality,
        log_input: args.log_input,
        pairing_key_file: args.pairing_key_file.clone(),
        device: args.device.clone(),
        approvals: args.approvals.clone(),
        instance_name: args
            .instance_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| {
                std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string())
            }),
        platform: "windows".to_string(),
    }
}
