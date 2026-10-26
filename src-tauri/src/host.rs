//! Host (Server) Session Manager for OrchardPane
//!
//! Manages screen capture loops, input injection, RFB 3.8 server listener,
//! mDNS Bonjour advertisement, anti-mirror window exclusion, and guest permissions.

use std::io::{Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use orchardpane_bonjour_discovery::HostAdvertiser;
use orchardpane_input_injector::{GuestPermission, InputInjector};
use orchardpane_orchard_stream::{MulticastBroadcaster, MULTICAST_PORT};
use orchardpane_rfb_protocol::{
    pack_binary_frame_batch, start_rfb_server, DirtyRect, GuestEvent, GuestInfo, HostAuthMode,
    HostConfig, HostServerHandle, OrchardWireControl, ServerFrame, ServerRect, WireDisplayInfo,
};
use orchardpane_screen_capture::{
    create_capturer, enumerate_displays, exclude_window_from_capture, DisplayInfo,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::{broadcast, mpsc, Mutex};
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
    display: Arc<std::sync::RwLock<DisplayInfo>>,
    active_display_id: Arc<AtomicU32>,
    auth_mode: HostAuthMode,
    stop_flag: Arc<AtomicBool>,
    capture_task: JoinHandle<()>,
    event_task: JoinHandle<()>,
    mcast_task: JoinHandle<()>,
    clipboard_task: JoinHandle<()>,
    window_hwnd: isize,
    app_handle: AppHandle,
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

            let (disp_name, disp_width, disp_height) = session.display.read().map_or_else(
                |_| (String::new(), 0, 0),
                |d| (d.name.clone(), d.width, d.height),
            );

            HostStatus {
                is_hosting: true,
                bound_port: session.server_handle.bound_port,
                display_name: disp_name,
                display_width: disp_width,
                display_height: disp_height,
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
            default_view_only: req.default_view_only,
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

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_flag_cap = Arc::clone(&stop_flag);
        let active_display_id = Arc::new(AtomicU32::new(req.display_id));
        let active_display_id_cap = Arc::clone(&active_display_id);
        let active_display_id_event = Arc::clone(&active_display_id);

        let session_display = Arc::new(std::sync::RwLock::new(display.clone()));
        let session_display_for_event = Arc::clone(&session_display);

        // Broadcast initial DisplayList
        let all_displays = enumerate_displays();
        let wire_displays: Vec<WireDisplayInfo> = all_displays
            .iter()
            .map(|d| WireDisplayInfo {
                id: d.id,
                name: d.name.clone(),
                width: d.width,
                height: d.height,
                is_primary: d.is_primary,
            })
            .collect();
        server_handle.broadcast_control(OrchardWireControl::DisplayList {
            active_display_id: req.display_id,
            displays: wire_displays,
        });

        // 6. Spawn screen capture loop (targeting ~30-60 FPS)
        let display_for_cap = display.clone();
        let frame_broadcast = frame_tx.clone();

        let capture_task = tokio::task::spawn_blocking(move || {
            let mut current_id = active_display_id_cap.load(Ordering::Relaxed);
            let mut capturer = match create_capturer(&display_for_cap) {
                Ok(c) => c,
                Err(e) => {
                    tracing::error!("Failed to initialize screen capturer: {e}");
                    return;
                }
            };

            let interval = Duration::from_millis(16); // ~60 fps
            while !stop_flag_cap.load(Ordering::Relaxed) {
                let start = std::time::Instant::now();
                let requested_id = active_display_id_cap.load(Ordering::Relaxed);
                if requested_id != current_id {
                    let all_displays = enumerate_displays();
                    if let Some(target_disp) =
                        all_displays.into_iter().find(|d| d.id == requested_id)
                    {
                        match create_capturer(&target_disp) {
                            Ok(new_cap) => {
                                capturer = new_cap;
                                current_id = requested_id;
                                tracing::info!(
                                    id = requested_id,
                                    "Switched screen capturer to new display"
                                );
                            }
                            Err(e) => {
                                tracing::warn!(
                                    "Failed to switch display capturer to id {requested_id}: {e}"
                                );
                            }
                        }
                    }
                }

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

                        let cursor_pos = frame.cursor.and_then(|c| {
                            if c.visible && c.x >= 0 && c.y >= 0 {
                                let x = u16::try_from(c.x).ok()?;
                                let y = u16::try_from(c.y).ok()?;
                                Some((x, y))
                            } else {
                                None
                            }
                        });

                        let server_frame = ServerFrame {
                            width: frame.width,
                            height: frame.height,
                            rgba: frame.rgba,
                            dirty_rects,
                            cursor_pos,
                        };

                        if let Err(error) = frame_broadcast.send(server_frame) {
                            tracing::debug!(?error, "frame_broadcast.send failed");
                        }
                    }
                    Err(e) => {
                        tracing::warn!("Screen capture frame error: {e}");
                    }
                }

                if let Some(rem) = interval.checked_sub(start.elapsed()) {
                    std::thread::sleep(rem);
                }
            }
            tracing::info!("Screen capture loop stopped");
        });

        // 7. Spawn guest event processing loop
        let injector_events = Arc::clone(&injector);
        let app_handle = app.clone();
        let guests_map = Arc::clone(&server_handle.guests);
        let server_handle_events = Arc::clone(&server_handle);
        let lan_broadcast_active = Arc::new(AtomicBool::new(false));
        let lan_broadcast_active_event = Arc::clone(&lan_broadcast_active);

        let last_clipboard = Arc::new(std::sync::Mutex::new(String::new()));
        let last_clipboard_for_guest = Arc::clone(&last_clipboard);
        let last_clipboard_for_poll = Arc::clone(&last_clipboard);

        let event_task = tokio::spawn(async move {
            while let Some(event) = guest_event_rx.recv().await {
                match event {
                    GuestEvent::ClientConnected { guest_id, addr } => {
                        if let Err(error) = app_handle.emit(
                            "host-guest-connected",
                            serde_json::json!({
                                "guest_id": guest_id,
                                "addr": addr,
                                "view_only": req.default_view_only,
                            }),
                        ) {
                            tracing::debug!(?error, "app_handle.emit failed");
                        }
                        let all_displays = enumerate_displays();
                        let active_id = active_display_id_event.load(Ordering::Relaxed);
                        let wire_displays: Vec<WireDisplayInfo> = all_displays
                            .iter()
                            .map(|d| WireDisplayInfo {
                                id: d.id,
                                name: d.name.clone(),
                                width: d.width,
                                height: d.height,
                                is_primary: d.is_primary,
                            })
                            .collect();
                        server_handle_events.broadcast_control(OrchardWireControl::DisplayList {
                            active_display_id: active_id,
                            displays: wire_displays,
                        });
                    }
                    GuestEvent::ClientDisconnected { guest_id } => {
                        injector_events.lock().await.release_all();
                        if let Err(error) = app_handle.emit(
                            "host-guest-disconnected",
                            serde_json::json!({
                                "guest_id": guest_id,
                            }),
                        ) {
                            tracing::debug!(?error, "app_handle.emit failed");
                        }
                    }
                    GuestEvent::Pointer {
                        guest_id,
                        button_mask,
                        x,
                        y,
                    } => {
                        let view_only = guests_map
                            .lock()
                            .await
                            .get(&guest_id)
                            .map_or(req.default_view_only, |g| g.view_only);
                        if !view_only {
                            let perm = GuestPermission {
                                allow_mouse: true,
                                allow_keyboard: true,
                                allow_clipboard: true,
                            };
                            injector_events
                                .lock()
                                .await
                                .inject_pointer(button_mask, x, y, &perm);
                        }
                    }
                    GuestEvent::Key {
                        guest_id,
                        down,
                        keysym,
                    } => {
                        let view_only = guests_map
                            .lock()
                            .await
                            .get(&guest_id)
                            .map_or(req.default_view_only, |g| g.view_only);
                        if !view_only {
                            let perm = GuestPermission {
                                allow_mouse: true,
                                allow_keyboard: true,
                                allow_clipboard: true,
                            };
                            injector_events.lock().await.inject_key(down, keysym, &perm);
                        }
                    }
                    GuestEvent::Clipboard { guest_id, text } => {
                        if let Ok(mut guard) = last_clipboard_for_guest.lock() {
                            (*guard).clone_from(&text);
                        }
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if let Err(error) = cb.set_text(text.clone()) {
                                tracing::warn!(?error, "cb.set_text failed");
                            }
                        }
                        if let Err(error) = app_handle.emit(
                            "host-clipboard-update",
                            serde_json::json!({
                                "guest_id": guest_id,
                                "text": text,
                            }),
                        ) {
                            tracing::debug!(?error, "app_handle.emit failed");
                        }
                    }
                    GuestEvent::SwitchDisplay {
                        guest_id,
                        display_id,
                    } => {
                        let all_displays = enumerate_displays();
                        if let Some(target) = all_displays.iter().find(|d| d.id == display_id) {
                            if let Ok(mut disp_guard) = session_display_for_event.write() {
                                *disp_guard = target.clone();
                            }
                            active_display_id_event.store(display_id, Ordering::SeqCst);
                            injector_events.lock().await.update_bounds(
                                target.x,
                                target.y,
                                target.width,
                                target.height,
                            );
                            let wire_displays: Vec<WireDisplayInfo> = all_displays
                                .iter()
                                .map(|d| WireDisplayInfo {
                                    id: d.id,
                                    name: d.name.clone(),
                                    width: d.width,
                                    height: d.height,
                                    is_primary: d.is_primary,
                                })
                                .collect();
                            server_handle_events.broadcast_control(
                                OrchardWireControl::DisplayList {
                                    active_display_id: display_id,
                                    displays: wire_displays,
                                },
                            );
                            if let Err(error) = app_handle.emit(
                                "host-display-switched",
                                serde_json::json!({
                                    "guest_id": guest_id,
                                    "display_id": display_id,
                                    "name": target.name,
                                    "width": target.width,
                                    "height": target.height,
                                }),
                            ) {
                                tracing::debug!(?error, "app_handle.emit failed");
                            }
                        }
                    }
                    GuestEvent::FileChunk {
                        guest_id,
                        transfer_id,
                        file_name,
                        offset,
                        total_bytes,
                        data,
                        is_last,
                    } => {
                        let clean_name = std::path::Path::new(&file_name)
                            .file_name()
                            .and_then(|f| f.to_str())
                            .unwrap_or("received_file")
                            .to_string();

                        let download_dir = dirs::download_dir()
                            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                            .unwrap_or_else(|| std::path::PathBuf::from("."));
                        let target_dir = download_dir.join("OrchardPane");
                        if let Err(error) = std::fs::create_dir_all(&target_dir) {
                            tracing::warn!(?error, "std::fs::create_dir_all failed");
                        }
                        let dest_path = target_dir.join(&clean_name);

                        if let Ok(mut file) = std::fs::OpenOptions::new()
                            .create(true)
                            .write(true)
                            .truncate(offset == 0)
                            .open(&dest_path)
                        {
                            if let Err(error) = file.seek(SeekFrom::Start(offset)) {
                                tracing::warn!(?error, "file.seek failed");
                            }
                            if let Err(error) = file.write_all(&data) {
                                tracing::warn!(?error, "file.write_all failed");
                            }
                        }

                        if let Err(error) = app_handle.emit(
                            "host-file-transfer-progress",
                            serde_json::json!({
                                "guest_id": guest_id,
                                "transfer_id": transfer_id,
                                "file_name": clean_name,
                                "offset": offset + data.len() as u64,
                                "total_bytes": total_bytes,
                                "is_last": is_last,
                            }),
                        ) {
                            tracing::debug!(?error, "app_handle.emit failed");
                        }
                    }
                    GuestEvent::QualityModeChanged { guest_id, mode } => {
                        tracing::info!(%guest_id, %mode, "Guest requested streaming quality mode change");
                        lan_broadcast_active_event.store(mode == "LanBroadcast", Ordering::Relaxed);
                    }
                }
            }
        });

        // 8. Spawn LAN UDP multicast broadcast task
        let mcast_broadcaster = Arc::new(Mutex::new(
            MulticastBroadcaster::bind(MULTICAST_PORT).await.ok(),
        ));
        let mut mcast_frame_rx = frame_tx.subscribe();
        let mcast_active = Arc::clone(&lan_broadcast_active);
        let mcast_sender = Arc::clone(&mcast_broadcaster);
        let stop_mcast = Arc::clone(&stop_flag);

        let mcast_task = tokio::spawn(async move {
            while !stop_mcast.load(Ordering::Relaxed) {
                match mcast_frame_rx.recv().await {
                    Ok(frame) => {
                        if mcast_active.load(Ordering::Relaxed) && !frame.dirty_rects.is_empty() {
                            let dirty_rects: Vec<DirtyRect> = frame
                                .dirty_rects
                                .iter()
                                .map(|r| {
                                    let mut rgba = Vec::with_capacity(
                                        r.width as usize * r.height as usize * 4,
                                    );
                                    for row in 0..r.height {
                                        let src_idx = ((r.y + row) as usize * frame.width as usize
                                            + r.x as usize)
                                            * 4;
                                        let end_idx = src_idx + r.width as usize * 4;
                                        if end_idx <= frame.rgba.len() {
                                            rgba.extend_from_slice(&frame.rgba[src_idx..end_idx]);
                                        }
                                    }
                                    DirtyRect {
                                        x: r.x,
                                        y: r.y,
                                        width: r.width,
                                        height: r.height,
                                        rgba,
                                    }
                                })
                                .collect();
                            let packed =
                                pack_binary_frame_batch(frame.width, frame.height, &dirty_rects);
                            let mut guard = mcast_sender.lock().await;
                            if let Some(broadcaster) = guard.as_mut() {
                                if let Err(e) = broadcaster.broadcast_frame(&packed).await {
                                    tracing::warn!("Multicast broadcast frame failed: {e}");
                                }
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // 9. Spawn Host Clipboard Change Poller (500ms)
        let server_handle_for_clip = Arc::clone(&server_handle);
        let stop_flag_clip = Arc::clone(&stop_flag);

        let clipboard_task = tokio::task::spawn_blocking(move || {
            let mut clipboard = match arboard::Clipboard::new() {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!("Failed to initialize host clipboard listener: {e}");
                    return;
                }
            };

            while !stop_flag_clip.load(Ordering::Relaxed) {
                if let Ok(current_text) = clipboard.get_text() {
                    if !current_text.is_empty() {
                        let mut should_broadcast = false;
                        if let Ok(mut guard) = last_clipboard_for_poll.lock() {
                            if *guard != current_text {
                                (*guard).clone_from(&current_text);
                                should_broadcast = true;
                            }
                        }
                        if should_broadcast {
                            server_handle_for_clip.broadcast_clipboard(current_text);
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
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
            display: session_display,
            active_display_id,
            auth_mode: req.auth_mode,
            stop_flag,
            capture_task,
            event_task,
            mcast_task,
            clipboard_task,
            window_hwnd,
            app_handle: app.clone(),
        });

        Ok(status)
    }

    /// Stops hosting, restores window affinity, and releases held keys.
    pub(crate) async fn stop_hosting(&self) -> Result<(), String> {
        let mut guard = self.active_session.lock().await;
        if let Some(session) = guard.take() {
            session.stop_flag.store(true, Ordering::SeqCst);
            session.server_handle.stop();
            session.capture_task.abort();
            session.event_task.abort();
            session.mcast_task.abort();
            session.clipboard_task.abort();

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
            session.server_handle.kick_guest(guest_id).await;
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

    /// Broadcasts text to all connected guests via ServerCutText (msg_type 3).
    pub(crate) async fn send_host_clipboard(&self, text: String) -> Result<(), String> {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            session.server_handle.broadcast_clipboard(text);
            Ok(())
        } else {
            Err("Host server is not running".to_string())
        }
    }

    /// Broadcasts desktop audio packet to connected OrchardStream guests.
    #[allow(dead_code)]
    pub(crate) async fn broadcast_audio(
        &self,
        pkt: orchardpane_rfb_protocol::AudioPacket,
    ) -> Result<(), String> {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            session.server_handle.broadcast_audio(pkt);
            Ok(())
        } else {
            Err("Host server is not running".to_string())
        }
    }

    /// Switches the captured monitor live during hosting.
    pub(crate) async fn switch_display(&self, display_id: u32) -> Result<(), String> {
        let guard = self.active_session.lock().await;
        if let Some(ref session) = *guard {
            let displays = enumerate_displays();
            if let Some(target) = displays.iter().find(|d| d.id == display_id) {
                if let Ok(mut disp_guard) = session.display.write() {
                    *disp_guard = target.clone();
                }
                session
                    .active_display_id
                    .store(display_id, Ordering::SeqCst);
                session.injector.lock().await.update_bounds(
                    target.x,
                    target.y,
                    target.width,
                    target.height,
                );
                let wire_displays: Vec<WireDisplayInfo> = displays
                    .iter()
                    .map(|d| WireDisplayInfo {
                        id: d.id,
                        name: d.name.clone(),
                        width: d.width,
                        height: d.height,
                        is_primary: d.is_primary,
                    })
                    .collect();
                session
                    .server_handle
                    .broadcast_control(OrchardWireControl::DisplayList {
                        active_display_id: display_id,
                        displays: wire_displays,
                    });
                if let Err(error) = session.app_handle.emit(
                    "host-display-switched",
                    serde_json::json!({
                        "guest_id": "host",
                        "display_id": display_id,
                        "name": target.name,
                        "width": target.width,
                        "height": target.height,
                    }),
                ) {
                    tracing::debug!(?error, "session.app_handle.emit failed");
                }
                Ok(())
            } else {
                Err(format!("Display {display_id} not found"))
            }
        } else {
            Err("Host server is not running".to_string())
        }
    }
}
