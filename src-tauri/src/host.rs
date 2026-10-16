//! Host (Server) Session Manager for OrchardPane
//!
//! Manages screen capture loops, input injection, RFB 3.8 server listener,
//! mDNS Bonjour advertisement, anti-mirror window exclusion, and guest permissions.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use orchardpane_bonjour_discovery::HostAdvertiser;
use orchardpane_input_injector::{GuestPermission, InputInjector};
use orchardpane_rfb_protocol::{
    start_rfb_server, GuestEvent, GuestInfo, HostAuthMode, HostConfig, HostServerHandle,
    ServerFrame, ServerRect,
};
#[cfg(target_os = "windows")]
use orchardpane_screen_capture::windows_capture::WindowsGdiCapturer;
use orchardpane_screen_capture::{enumerate_displays, exclude_window_from_capture, DisplayInfo};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::{broadcast, mpsc, Mutex, Notify};
use tokio::task::JoinHandle;

/// Configuration payload requested by frontend to start hosting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StartHostRequest {
    pub(crate) display_id: u32,
    pub(crate) auth_mode: HostAuthMode,
    pub(crate) port: u16,
    pub(crate) default_view_only: bool,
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

#[derive(Debug)]
struct ActiveHostSession {
    server_handle: Arc<HostServerHandle>,
    _advertiser: HostAdvertiser,
    injector: Arc<Mutex<InputInjector>>,
    display: DisplayInfo,
    auth_mode: HostAuthMode,
    stop_notify: Arc<Notify>,
    capture_task: JoinHandle<()>,
    event_task: JoinHandle<()>,
    window_hwnd: isize,
}

/// Thread-safe manager for host mode operations.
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
            let guest_map = session.server_handle.guests.lock().await;
            let guests: Vec<GuestInfo> = guest_map.values().cloned().collect();

            HostStatus {
                is_hosting: true,
                bound_port: session.server_handle.bound_port,
                display_name: session.display.name.clone(),
                display_width: session.display.width,
                display_height: session.display.height,
                auth_mode: session.auth_mode.clone(),
                guests,
            }
        } else {
            HostStatus {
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

    /// Starts hosting the chosen display.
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
            .ok_or_else(|| format!("Display with ID {} not found", req.display_id))?;

        let width = u16::try_from(display.width).map_err(|e| e.to_string())?;
        let height = u16::try_from(display.height).map_err(|e| e.to_string())?;

        // 1. Exclude this application window from screen capture to prevent mirror loops
        if window_hwnd != 0 {
            exclude_window_from_capture(window_hwnd, true);
        }

        // 2. Prepare frame broadcast channel and event channels
        let (frame_tx, _) = broadcast::channel::<ServerFrame>(8);
        let (guest_event_tx, mut guest_event_rx) = mpsc::channel::<GuestEvent>(64);

        // 3. Start RFB 3.8 Server
        let server_cfg = HostConfig {
            bind_addr: "0.0.0.0".to_string(),
            port: req.port,
            auth_mode: req.auth_mode.clone(),
            name: format!("OrchardPane ({})", display.name),
            width,
            height,
        };

        let server_handle = start_rfb_server(server_cfg, frame_tx.clone(), guest_event_tx)
            .await
            .map_err(|e| e.to_string())?;

        // 4. Advertise host on LAN via mDNS
        let host_uuid = format!("orchardpane-host-{}", server_handle.bound_port);
        let advertiser = HostAdvertiser::register(
            "OrchardPane Host",
            server_handle.bound_port,
            &host_uuid,
            std::env::consts::OS,
        )?;

        // 5. Initialize input injector
        let injector = Arc::new(Mutex::new(InputInjector::new(
            display.x,
            display.y,
            display.width,
            display.height,
        )));

        let stop_notify = Arc::new(Notify::new());

        // 6. Spawn screen capture loop (targeting ~30-60 FPS)
        let display_for_cap = display.clone();
        let frame_broadcast = frame_tx.clone();

        let capture_task = tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                let mut capturer = match WindowsGdiCapturer::new(&display_for_cap) {
                    Ok(c) => c,
                    Err(e) => {
                        tracing::error!("Failed to initialize GDI capturer: {e}");
                        return;
                    }
                };

                let interval = Duration::from_millis(33); // ~30 fps
                loop {
                    let start = std::time::Instant::now();
                    match capturer.capture_frame() {
                        Ok(frame) => {
                            let dirty_rects = frame
                                .dirty_rects
                                .into_iter()
                                .map(|r| ServerRect {
                                    x: r.x,
                                    y: r.y,
                                    width: r.width,
                                    height: r.height,
                                })
                                .collect();

                            let server_frame = ServerFrame {
                                width: frame.width,
                                height: frame.height,
                                rgba: frame.rgba,
                                dirty_rects,
                            };

                            let _ = frame_broadcast.send(server_frame);
                        }
                        Err(e) => {
                            tracing::warn!("Screen capture frame error: {e}");
                        }
                    }

                    if let Some(rem) = interval.checked_sub(start.elapsed()) {
                        std::thread::sleep(rem);
                    }
                }
            }
        });

        // 7. Spawn guest event processing loop
        let injector_events = Arc::clone(&injector);
        let app_handle = app.clone();

        let event_task = tokio::spawn(async move {
            let mut permissions: HashMap<String, GuestPermission> = HashMap::new();

            while let Some(event) = guest_event_rx.recv().await {
                match event {
                    GuestEvent::ClientConnected { guest_id, addr } => {
                        let perm = GuestPermission {
                            allow_mouse: !req.default_view_only,
                            allow_keyboard: !req.default_view_only,
                            allow_clipboard: true,
                        };
                        permissions.insert(guest_id.clone(), perm);
                        let _ = app_handle.emit(
                            "host-guest-connected",
                            serde_json::json!({
                                "guest_id": guest_id,
                                "addr": addr,
                                "view_only": req.default_view_only,
                            }),
                        );
                    }
                    GuestEvent::ClientDisconnected { guest_id } => {
                        permissions.remove(&guest_id);
                        injector_events.lock().await.release_all();
                        let _ = app_handle.emit(
                            "host-guest-disconnected",
                            serde_json::json!({
                                "guest_id": guest_id,
                            }),
                        );
                    }
                    GuestEvent::Pointer {
                        guest_id,
                        button_mask,
                        x,
                        y,
                    } => {
                        let perm = permissions.get(&guest_id).copied().unwrap_or_default();
                        injector_events
                            .lock()
                            .await
                            .inject_pointer(button_mask, x, y, &perm);
                    }
                    GuestEvent::Key {
                        guest_id,
                        down,
                        keysym,
                    } => {
                        let perm = permissions.get(&guest_id).copied().unwrap_or_default();
                        injector_events.lock().await.inject_key(down, keysym, &perm);
                    }
                }
            }
        });

        let status = HostStatus {
            is_hosting: true,
            bound_port: server_handle.bound_port,
            display_name: display.name.clone(),
            display_width: display.width,
            display_height: display.height,
            auth_mode: req.auth_mode.clone(),
            guests: Vec::new(),
        };

        *guard = Some(ActiveHostSession {
            server_handle,
            _advertiser: advertiser,
            injector,
            display,
            auth_mode: req.auth_mode,
            stop_notify,
            capture_task,
            event_task,
            window_hwnd,
        });

        Ok(status)
    }

    /// Stops hosting, restores window affinity, and releases held keys.
    pub(crate) async fn stop_hosting(&self) -> Result<(), String> {
        let mut guard = self.active_session.lock().await;
        if let Some(session) = guard.take() {
            session.server_handle.stop();
            session.stop_notify.notify_waiters();
            session.capture_task.abort();
            session.event_task.abort();

            session.injector.lock().await.release_all();

            if session.window_hwnd != 0 {
                exclude_window_from_capture(session.window_hwnd, false);
            }

            tracing::info!("Host server stopped cleanly");
        }
        Ok(())
    }

    /// Kicks an active guest by ID.
    pub(crate) async fn kick_guest(&self, guest_id: &str) -> Result<(), String> {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            session.server_handle.guests.lock().await.remove(guest_id);
            session.injector.lock().await.release_all();
            Ok(())
        } else {
            Err("Host server is not running".to_string())
        }
    }

    /// Toggles view-only or remote control for a connected guest.
    pub(crate) async fn set_guest_permission(
        &self,
        guest_id: &str,
        view_only: bool,
    ) -> Result<(), String> {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            if let Some(guest) = session.server_handle.guests.lock().await.get_mut(guest_id) {
                guest.view_only = view_only;
                if view_only {
                    session.injector.lock().await.release_all();
                }
                Ok(())
            } else {
                Err(format!("Guest {guest_id} not found"))
            }
        } else {
            Err("Host server is not running".to_string())
        }
    }
}
