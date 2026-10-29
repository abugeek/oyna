//! Consolidated Low-Latency Windows Host Session Manager for OrchardPane
//!
//! Powered directly by `orchardpane_windows_host`:
//! - ScreenCaptureKit / DXGI + Hardware NVENC (H.264/HEVC/AV1)
//! - OPV2 (UDP + FEC + pacing) and OPV1 (TCP)
//! - WASAPI loopback audio + Opus
//! - mDNS Bonjour auto-advertisement (`_orchardpane._tcp`)
//! - In-process Tokio task execution (no external .exe required)

use crate::AppError;
#[cfg(target_os = "windows")]
use orchardpane_pairing::PinPolicy;
use orchardpane_pairing::{PinTracker, PinUpdate};
use orchardpane_rfb_protocol::{GuestInfo, HostAuthMode};
#[cfg(target_os = "windows")]
use orchardpane_screen_capture::exclude_window_from_capture;
use orchardpane_screen_capture::{DisplayInfo, enumerate_displays};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tauri::AppHandle;
#[cfg(target_os = "windows")]
use tauri::Emitter;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

/// How long the host task may take to honour the shutdown watch before it is
/// aborted.
const HOST_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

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
    pub(crate) guests: Vec<GuestInfo>,
}

/// Event payload for `host-pin-updated` (snake_case on the wire).
#[cfg(target_os = "windows")]
#[derive(Clone, Serialize)]
struct HostPinUpdated {
    pin: Option<String>,
    attempts_remaining: u8,
    expires_at_ms: Option<u64>,
    active: bool,
}

#[derive(Debug)]
struct ActiveHostSession {
    bound_port: u16,
    display_name: String,
    display_width: u32,
    display_height: u32,
    auth_mode: HostAuthMode,
    shutdown_tx: watch::Sender<bool>,
    task_handle: JoinHandle<()>,
    pin_tracker: Option<Arc<Mutex<PinTracker>>>,
    pin_updates: Option<watch::Sender<PinUpdate>>,
    pin_task: Option<JoinHandle<()>>,
}

impl HostStatus {
    fn idle() -> Self {
        Self {
            is_hosting: false,
            bound_port: 0,
            display_name: String::new(),
            display_width: 0,
            display_height: 0,
            auth_mode: HostAuthMode::None,
            guests: Vec::new(),
        }
    }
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
            // A task that exited (bind failure, encoder error) is no longer
            // hosting, even though the manager still holds its record.
            if session.task_handle.is_finished() {
                tracing::warn!(
                    port = session.bound_port,
                    "Host task finished while still recorded as active"
                );
                return HostStatus::idle();
            }
            HostStatus {
                is_hosting: true,
                bound_port: session.bound_port,
                display_name: session.display_name.clone(),
                display_width: session.display_width,
                display_height: session.display_height,
                auth_mode: session.auth_mode.clone(),
                guests: Vec::new(),
            }
        } else {
            HostStatus::idle()
        }
    }

    /// Starts hosting with consolidated low-latency hardware encoder.
    pub(crate) async fn start_hosting(
        &self,
        app: AppHandle,
        req: StartHostRequest,
        window_hwnd: isize,
    ) -> Result<HostStatus, AppError> {
        #[cfg_attr(
            not(target_os = "windows"),
            expect(
                unused_mut,
                reason = "the active-session guard is only written on Windows"
            )
        )]
        let mut guard = self.active_session.lock().await;
        if guard.is_some() {
            return Err(AppError::Message(
                "Host server is already running".to_string(),
            ));
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = (app, req, window_hwnd);
            Err(AppError::Message(
                "Consolidated host is currently available on Windows".to_string(),
            ))
        }

        #[cfg(target_os = "windows")]
        let (disp_name, disp_width, disp_height, bound_port) = {
            let displays = tokio::task::spawn_blocking(enumerate_displays)
                .await
                .map_err(|error| {
                    AppError::Message(format!("display enumeration failed: {error}"))
                })?;
            let display = displays
                .iter()
                .find(|display| display.id == req.display_id)
                .or_else(|| displays.first())
                .cloned()
                .ok_or_else(|| AppError::Message("No display found".to_string()))?;

            if window_hwnd != 0 {
                // `exclude_window_from_capture` walks the Win32 window list.
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    exclude_window_from_capture(window_hwnd, false)
                })
                .await
                {
                    tracing::warn!(%error, "exclude_window_from_capture task failed");
                }
            }

            let bound_port = if req.port == 0 || req.port == 5900 {
                5901
            } else {
                req.port
            };
            (
                display.name.clone(),
                display.width,
                display.height,
                bound_port,
            )
        };

        #[cfg(target_os = "windows")]
        {
            let is_game = req.mode.as_deref() == Some("game");
            let fps = req.fps.unwrap_or(if is_game { 120 } else { 60 });
            let bitrate_kbps = req
                .bitrate_kbps
                .unwrap_or(if is_game { 80_000 } else { 50_000 });
            let encode_quality = !is_game;
            let pairing_pin = match req.auth_mode {
                HostAuthMode::Pin(ref p) if !p.trim().is_empty() => Some(p.trim().to_string()),
                _ => None,
            };
            let pairing_key_file = pairing_pin
                .as_ref()
                .map(|_| crate::storage::host_identity_path().display().to_string());
            let pin_tracker = pairing_pin
                .as_ref()
                .map(|pin| PinTracker::from_pin(pin, PinPolicy::default()))
                .transpose()
                .map_err(|error| AppError::Message(format!("PIN: {error}")))?
                .map(|tracker| Arc::new(Mutex::new(tracker)));
            let (pin_updates_tx, mut pin_updates_rx) = watch::channel(PinUpdate::inactive());
            let pin_app = app.clone();
            let pin_task = tokio::spawn(async move {
                while pin_updates_rx.changed().await.is_ok() {
                    let update = pin_updates_rx.borrow_and_update().clone();
                    let payload = HostPinUpdated {
                        pin: update.pin.clone(),
                        attempts_remaining: update.attempts_remaining,
                        expires_at_ms: update.expires_at_ms,
                        active: update.active,
                    };
                    if let Err(error) = pin_app.emit("host-pin-updated", payload) {
                        tracing::warn!(%error, "Failed to emit host-pin-updated");
                    }
                }
            });
            if pin_tracker.is_none() {
                // Non-PIN modes still publish one inactive update so the UI can
                // clear any PIN left from a previous host session.
                pin_updates_tx.send_replace(PinUpdate::inactive());
            }

            let args = orchardpane_windows_host::HostArgs {
                bind: "0.0.0.0".to_string(),
                port: bound_port,
                fps,
                bitrate_kbps,
                monitor: (req.display_id as usize).max(1),
                log_input: false,
                pairing_key_file,
                pairing_pin,
                allow_legacy_pairing: true,
                pin_tracker: pin_tracker.clone(),
                pin_updates: Some(pin_updates_tx.clone()),
                opus: true,
                audio_bitrate_kbps: 192,
                audio_redundancy: 0,
                encode_quality,
                max_viewers: 4,
                require_consent: false,
                view_only: req.default_view_only,
                latency_sample: 60,
            };

            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let app_clone = app.clone();
            let task_handle = tokio::spawn(async move {
                tracing::info!(bound_port, "Consolidated Windows Host task started");
                if let Err(e) = orchardpane_windows_host::run_with_shutdown(args, shutdown_rx).await
                {
                    tracing::error!(error = %e, "Windows Host ended with error");
                }
                if let Err(error) = app_clone.emit("host-stopped", ()) {
                    tracing::warn!(%error, "Failed to emit host-stopped");
                }
            });

            *guard = Some(ActiveHostSession {
                bound_port,
                display_name: disp_name.clone(),
                display_width: disp_width,
                display_height: disp_height,
                auth_mode: req.auth_mode.clone(),
                shutdown_tx,
                task_handle,
                pin_tracker,
                pin_updates: Some(pin_updates_tx),
                pin_task: Some(pin_task),
            });

            if let Err(error) = app.emit(
                "host-started",
                serde_json::json!({
                    "port": bound_port,
                    "display": disp_name,
                }),
            ) {
                tracing::warn!(%error, "Failed to emit host-started");
            }
            tracing::info!(bound_port, %disp_name, "Consolidated Windows Host active");
        }

        #[cfg(target_os = "windows")]
        {
            Ok(HostStatus {
                is_hosting: true,
                bound_port,
                display_name: disp_name,
                display_width: disp_width,
                display_height: disp_height,
                auth_mode: req.auth_mode,
                guests: Vec::new(),
            })
        }
    }

    /// Stops hosting.
    ///
    /// Asks the host task to shut down through its watch channel, waits
    /// [`HOST_SHUTDOWN_TIMEOUT`] for it to finish, and only then aborts it.
    /// The session is removed from the manager before waiting, so a slow
    /// shutdown cannot block status or control commands.
    pub(crate) async fn stop_hosting(&self) -> Result<(), AppError> {
        let session = self.active_session.lock().await.take();
        let Some(session) = session else {
            return Ok(());
        };
        if let Err(error) = session.shutdown_tx.send(true) {
            tracing::debug!(%error, "Host task already stopped");
        }
        let ActiveHostSession {
            mut task_handle,
            pin_task,
            bound_port,
            ..
        } = session;
        if let Some(pin_task) = pin_task {
            pin_task.abort();
            let _ = pin_task.await;
        }
        if tokio::time::timeout(HOST_SHUTDOWN_TIMEOUT, &mut task_handle)
            .await
            .is_err()
        {
            tracing::warn!(
                timeout_ms = HOST_SHUTDOWN_TIMEOUT.as_millis(),
                "Host task ignored shutdown; aborting"
            );
            task_handle.abort();
        }
        tracing::info!(bound_port, "Consolidated Windows Host stopped");
        Ok(())
    }

    /// Rotates the live host PIN immediately. Only valid while hosting in PIN
    /// mode; emits the new state through the host's PIN update channel.
    pub(crate) async fn rotate_host_pin(&self) -> Result<(), AppError> {
        let guard = self.active_session.lock().await;
        let Some(session) = guard.as_ref() else {
            return Err(AppError::Message(
                "Host server is not running; start hosting first".to_string(),
            ));
        };
        if session.task_handle.is_finished() {
            return Err(AppError::Message(
                "Host server is not running; start hosting first".to_string(),
            ));
        }
        let Some(tracker) = &session.pin_tracker else {
            return Err(AppError::Message(
                "Host is not running in PIN mode".to_string(),
            ));
        };
        let Some(updates) = &session.pin_updates else {
            return Err(AppError::Message(
                "PIN update channel is unavailable".to_string(),
            ));
        };
        let mut tracker = tracker.lock().await;
        tracker.regenerate();
        updates.send_replace(tracker.update());
        Ok(())
    }

    /// Fails when no session is running, so controls never report success
    /// against a host that does not exist.
    async fn require_session(&self) -> Result<(), AppError> {
        if self.active_session.lock().await.is_some() {
            Ok(())
        } else {
            Err(AppError::Message(
                "No active host session; start hosting first".to_string(),
            ))
        }
    }

    /// Removes a guest from the running host.
    ///
    /// The in-process host started by
    /// [`orchardpane_windows_host::run_with_shutdown`] owns its guest table and
    /// exposes no control or event channel, so there is nothing this shell can
    /// address a kick to. Returning `Ok(())` here (as this used to) told the UI
    /// a guest had been removed when it had not. The runtime side is requested
    /// from WS-05 as a `HostArgs` event/control sender.
    pub(crate) async fn kick_guest(&self, _guest_id: &str) -> Result<(), AppError> {
        self.require_session().await?;
        Err(AppError::Unsupported("guest kick"))
    }

    /// Changes whether a guest may control this machine.
    ///
    /// Same runtime gap as [`Self::kick_guest`]: permissions live inside the
    /// host task with no channel to change them.
    pub(crate) async fn set_guest_permission(
        &self,
        _guest_id: &str,
        _view_only: bool,
    ) -> Result<(), AppError> {
        self.require_session().await?;
        Err(AppError::Unsupported("per-guest view-only permission"))
    }

    /// Switches the display being captured by the running host.
    ///
    /// The capture target is chosen once when
    /// [`orchardpane_windows_host::run_with_shutdown`] starts; changing it at
    /// runtime needs a host-side control message (WS-05).
    pub(crate) async fn switch_display(&self, _display_id: u32) -> Result<(), AppError> {
        self.require_session().await?;
        Err(AppError::Unsupported("runtime display switching"))
    }

    /// Pushes clipboard text to the connected guests.
    ///
    /// The host task owns the guest clipboard path; the shell cannot inject
    /// text into it without a control channel (WS-05).
    pub(crate) async fn send_host_clipboard(&self, _text: String) -> Result<(), AppError> {
        self.require_session().await?;
        Err(AppError::Unsupported("host clipboard injection"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(target_os = "windows"))]
    use orchardpane_pairing::PinPolicy;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn test_session(task_handle: JoinHandle<()>) -> ActiveHostSession {
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);
        ActiveHostSession {
            bound_port: 5901,
            display_name: "Test display".to_string(),
            display_width: 1920,
            display_height: 1080,
            auth_mode: HostAuthMode::None,
            shutdown_tx,
            task_handle,
            pin_tracker: None,
            pin_updates: None,
            pin_task: None,
        }
    }

    #[tokio::test]
    async fn guest_controls_fail_without_an_active_session() {
        let manager = HostManager::new();
        assert!(manager.kick_guest("guest-1").await.is_err());
        assert!(manager.set_guest_permission("guest-1", true).await.is_err());
        assert!(manager.switch_display(2).await.is_err());
        assert!(
            manager
                .send_host_clipboard("hello".to_string())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn guest_controls_never_report_success_the_runtime_cannot_honour() {
        let manager = HostManager::new();
        *manager.active_session.lock().await = Some(test_session(tokio::spawn(async {})));

        let errors = [
            manager.kick_guest("guest-1").await,
            manager.set_guest_permission("guest-1", true).await,
            manager.switch_display(2).await,
            manager.send_host_clipboard("hello".to_string()).await,
        ];
        for error in errors {
            assert!(
                matches!(error, Err(AppError::Unsupported(_))),
                "control must report the runtime gap, got {error:?}"
            );
        }
    }

    #[tokio::test]
    async fn status_reports_not_hosting_when_the_host_task_finished() {
        let manager = HostManager::new();
        *manager.active_session.lock().await = Some(test_session(tokio::spawn(async {})));
        // Let the task reach its end so `is_finished` is observable.
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !manager.get_status().await.is_hosting,
            "a dead host task must not be reported as hosting"
        );
    }

    #[tokio::test]
    async fn rotate_host_pin_rotates_and_emits_a_new_value() {
        let manager = HostManager::new();
        let tracker = Arc::new(Mutex::new(
            PinTracker::from_pin("482190", PinPolicy::default()).expect("tracker"),
        ));
        let (updates, mut receiver) = watch::channel(PinUpdate::inactive());
        *manager.active_session.lock().await = Some(ActiveHostSession {
            pin_tracker: Some(Arc::clone(&tracker)),
            pin_updates: Some(updates),
            ..test_session(tokio::spawn(async {
                std::future::pending::<()>().await;
            }))
        });
        let before = tracker.lock().await.pin().to_string();

        manager.rotate_host_pin().await.expect("rotate");
        let after = tracker.lock().await.pin().to_string();
        assert_ne!(after, before);
        receiver.changed().await.expect("PIN update");
        let update = receiver.borrow_and_update().clone();
        assert!(update.active);
        assert_eq!(update.pin.as_deref(), Some(after.as_str()));
    }

    #[tokio::test]
    async fn rotate_host_pin_rejects_a_non_pin_session() {
        let manager = HostManager::new();
        *manager.active_session.lock().await = Some(test_session(tokio::spawn(async {})));
        assert!(manager.rotate_host_pin().await.is_err());
    }

    #[tokio::test]
    async fn stop_hosting_signals_and_joins_the_host_task() {
        let manager = HostManager::new();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let observed = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&observed);
        let task_handle = tokio::spawn(async move {
            if shutdown_rx.changed().await.is_ok() {
                flag.store(true, Ordering::SeqCst);
            }
        });
        *manager.active_session.lock().await = Some(ActiveHostSession {
            shutdown_tx,
            task_handle,
            ..test_session(tokio::spawn(async {}))
        });

        assert!(manager.stop_hosting().await.is_ok());
        assert!(
            observed.load(Ordering::SeqCst),
            "stop_hosting must let the host task observe the shutdown signal"
        );
        assert!(!manager.get_status().await.is_hosting);
    }
}
