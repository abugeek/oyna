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
    /// No screen at this host: one-off requests go to the owner's other
    /// devices for a signed approval (`--headless`).
    pub headless: bool,
    /// Live approval delivery for a headless host.
    pub approvals: Option<Arc<oyna_device::ApprovalHub>>,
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
            device: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: 4,
            require_consent: false,
            view_only: false,
            headless: false,
            approvals: None,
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
    oyna_host_engine::run_with_shutdown(
        engine_config(&args),
        windows_backends(observer),
        shutdown_rx,
    )
    .await
}

/// The Windows implementations of every backend the engine needs.
fn windows_backends(observer: Arc<dyn HostObserver>) -> Backends {
    Backends {
        display: Arc::new(WindowsDisplay),
        input: Arc::new(WindowsInput),
        audio: Some(Arc::new(WindowsAudio)),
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
        // behaviour. Wake-on-LAN for Windows hosts is Phase 2.
        power: None,
        wake: None,
        permissions: None,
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
        instance_name: std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows PC".to_string()),
        platform: "windows".to_string(),
    }
}
