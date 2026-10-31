//! Consolidated Low-Latency Windows Host Session Manager for OrchardPane
//!
//! Powered directly by `orchardpane_windows_host`:
//! - ScreenCaptureKit / DXGI + Hardware NVENC (H.264/HEVC/AV1)
//! - OPV2 (UDP + FEC + pacing) and OPV1 (TCP)
//! - WASAPI loopback audio + Opus
//! - mDNS Bonjour auto-advertisement (`_orchardpane._tcp`)
//! - In-process Tokio task execution (no external .exe required)

use orchardpane_screen_capture::{enumerate_displays, exclude_window_from_capture, DisplayInfo};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{watch, Mutex};
use tokio::task::JoinHandle;

/// How a viewer proves it may connect to this host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum HostAuthMode {
    None,
    /// The host's long pairing code, kept in the app data directory.
    PairingCode,
    Password(String),
}

/// Where the host keeps its pairing identity and long code.
fn host_pairing_key_file(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("app data directory: {error}"))?;
    std::fs::create_dir_all(&dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    Ok(dir.join("host-pairing.key"))
}

/// The long pairing code for `key_file`, creating the identity on first use.
fn host_pairing_code(key_file: &std::path::Path) -> Result<String, String> {
    orchardpane_pairing::HostIdentity::load_or_create(key_file)
        .map(|identity| identity.pairing_code())
        .map_err(|error| format!("pairing identity: {error}"))
}

/// A viewer currently connected to this host.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GuestInfo {
    pub(crate) id: String,
    pub(crate) addr: String,
    pub(crate) connected_at_secs: u64,
    pub(crate) view_only: bool,
}

/// Configuration payload requested by frontend to start hosting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StartHostRequest {
    pub(crate) display_id: u32,
    pub(crate) auth_mode: HostAuthMode,
    pub(crate) port: u16,
    pub(crate) default_view_only: bool,
    #[serde(default)]
    pub(crate) mode: Option<String>,
    #[serde(default)]
    pub(crate) fps: Option<u32>,
    #[serde(default)]
    pub(crate) bitrate_kbps: Option<u32>,
}

/// Live snapshot of the host server status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct HostStatus {
    pub(crate) is_hosting: bool,
    pub(crate) bound_port: u16,
    pub(crate) display_name: String,
    pub(crate) display_width: u32,
    pub(crate) display_height: u32,
    pub(crate) auth_mode: HostAuthMode,
    /// The code a viewer enters, when `auth_mode` is `PairingCode`.
    pub(crate) pairing_code: Option<String>,
    pub(crate) guests: Vec<GuestInfo>,
}

#[derive(Debug)]
struct ActiveHostSession {
    bound_port: u16,
    display_name: String,
    display_width: u32,
    display_height: u32,
    auth_mode: HostAuthMode,
    pairing_code: Option<String>,
    shutdown_tx: watch::Sender<bool>,
    task_handle: JoinHandle<()>,
}

/// Thread-safe manager for consolidated host mode operations.
#[derive(Debug)]
pub(crate) struct HostManager {
    active_session: Mutex<Option<ActiveHostSession>>,
}

impl HostManager {
    pub(crate) fn new() -> Self {
        Self {
            active_session: Mutex::new(None),
        }
    }

    /// List all displays available on this machine.
    pub(crate) fn list_displays() -> Vec<DisplayInfo> {
        enumerate_displays()
    }

    /// Returns current host status.
    pub(crate) async fn get_status(&self) -> HostStatus {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            HostStatus {
                is_hosting: true,
                bound_port: session.bound_port,
                display_name: session.display_name.clone(),
                display_width: session.display_width,
                display_height: session.display_height,
                auth_mode: session.auth_mode.clone(),
                pairing_code: session.pairing_code.clone(),
                guests: Vec::new(),
            }
        } else {
            HostStatus {
                is_hosting: false,
                bound_port: 0,
                display_name: String::new(),
                display_width: 0,
                display_height: 0,
                auth_mode: HostAuthMode::None,
                pairing_code: None,
                guests: Vec::new(),
            }
        }
    }

    /// Starts hosting with consolidated low-latency hardware encoder.
    pub(crate) async fn start_hosting(
        &self,
        app: AppHandle,
        req: StartHostRequest,
        window_hwnd: isize,
    ) -> Result<HostStatus, String> {
        let mut guard = self.active_session.lock().await;
        if guard.is_some() {
            return Err("Host server is already running".to_string());
        }

        let displays = enumerate_displays();
        let display = displays
            .into_iter()
            .find(|d| d.id == req.display_id)
            .or_else(|| enumerate_displays().into_iter().next())
            .ok_or_else(|| "No display found".to_string())?;

        let disp_name = display.name.clone();
        let disp_width = display.width;
        let disp_height = display.height;

        #[cfg(target_os = "windows")]
        if window_hwnd != 0 {
            exclude_window_from_capture(window_hwnd, false);
        }

        let key_path = match req.auth_mode {
            HostAuthMode::PairingCode => Some(host_pairing_key_file(&app)?),
            _ => None,
        };
        let pairing_code = key_path.as_deref().map(host_pairing_code).transpose()?;

        let bound_port = if req.port == 0 || req.port == 5900 {
            5901
        } else {
            req.port
        };

        #[cfg(target_os = "windows")]
        {
            let is_game = req.mode.as_deref() == Some("game");
            let fps = req.fps.unwrap_or(if is_game { 120 } else { 60 });
            let bitrate_kbps = req
                .bitrate_kbps
                .unwrap_or(if is_game { 80_000 } else { 50_000 });
            let encode_quality = !is_game;
            let args = orchardpane_windows_host::HostArgs {
                bind: "0.0.0.0".to_string(),
                port: bound_port,
                fps,
                bitrate_kbps,
                monitor: (req.display_id as usize).max(1),
                log_input: false,
                pairing_key_file: key_path.map(|path| path.to_string_lossy().into_owned()),
                device: None,
                opus: true,
                audio_bitrate_kbps: 192,
                audio_redundancy: 0,
                encode_quality,
                max_viewers: 4,
                require_consent: false,
                view_only: req.default_view_only,
            };

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let app_clone = app.clone();
            let task_handle = tokio::spawn(async move {
                tracing::info!(bound_port, "Consolidated Windows Host task started");
                if let Err(e) = orchardpane_windows_host::run_with_shutdown(args, shutdown_rx).await
                {
                    tracing::error!(error = %e, "Windows Host ended with error");
                }
                let _ = app_clone.emit("host-stopped", ());
            });

            *guard = Some(ActiveHostSession {
                bound_port,
                display_name: disp_name.clone(),
                display_width: disp_width,
                display_height: disp_height,
                auth_mode: req.auth_mode.clone(),
                pairing_code: pairing_code.clone(),
                shutdown_tx,
                task_handle,
            });

            let _ = app.emit(
                "host-started",
                serde_json::json!({
                    "port": bound_port,
                    "display": disp_name,
                }),
            );
            tracing::info!(bound_port, %disp_name, "Consolidated Windows Host active");
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (app, req, window_hwnd, key_path);
            return Err("Consolidated host is currently available on Windows".to_string());
        }

        Ok(HostStatus {
            is_hosting: true,
            bound_port,
            display_name: disp_name,
            display_width: disp_width,
            display_height: disp_height,
            auth_mode: req.auth_mode,
            pairing_code,
            guests: Vec::new(),
        })
    }

    /// Stops hosting.
    pub(crate) async fn stop_hosting(&self) -> Result<(), String> {
        let mut guard = self.active_session.lock().await;
        if let Some(session) = guard.take() {
            let _ = session.shutdown_tx.send(true);
            session.task_handle.abort();
            tracing::info!("Consolidated Windows Host stopped");
        }
        Ok(())
    }
}
