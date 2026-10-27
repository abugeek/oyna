#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_log;
mod host;
mod native_video;
mod session;
mod storage;
mod stream_client;
mod win_keyboard_hook;

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

use host::{HostManager, HostStatus, StartHostRequest};
use orchardpane_bonjour_discovery::{
    scan_mac_minis, scan_orchard_hosts, DiscoveredMac, OrchardHost,
};
use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig, MacSystemGesture};
use orchardpane_orchard_stream::{
    ControlMessage, StreamEngine, StreamingMetrics, StreamingQualityMode,
};
use orchardpane_rfb_protocol::{Credentials, ServerInit};
use orchardpane_screen_capture::{exclude_window_from_capture, DisplayInfo};
use session::{MacSessionHandle, SessionCommand};
use tauri::Manager;

#[derive(Debug)]
struct AppState {
    sessions: Mutex<HashMap<String, MacSessionHandle>>,
    input_bridge: Arc<Mutex<MacInputBridge>>,
    host: HostManager,
    stream_engine: Arc<Mutex<StreamEngine>>,
    inertia_running: Arc<std::sync::atomic::AtomicBool>,
}

/// Errors surfaced to the webview.
///
/// Commands used to collapse every failure into a free-form `String`, which
/// made it impossible to tell "not implemented" from "I/O failed" on the UI
/// side. Variants are converted to their `Display` text at the Tauri boundary
/// so the IPC contract stays `string`.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AppError {
    /// A plain failure with an already user-readable message.
    #[error("{0}")]
    Message(String),
    /// The operation is understood but the in-process host runtime cannot
    /// perform it yet (see the cross-workstream note in `host.rs`).
    #[error("not supported by the in-process host runtime: {0}")]
    Unsupported(&'static str),
    /// A filesystem, clipboard or socket operation failed.
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },
}

impl From<AppError> for String {
    fn from(error: AppError) -> Self {
        error.to_string()
    }
}

/// Runs blocking work (filesystem, OS keychain, Win32 enumeration) on the
/// blocking pool instead of stalling an async worker thread.
async fn run_blocking<T, F>(work: F) -> Result<T, AppError>
where
    F: FnOnce() -> Result<T, AppError> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| AppError::Message(format!("blocking task failed: {error}")))?
}

#[tauri::command]
async fn discover_macs() -> Result<Vec<DiscoveredMac>, String> {
    tracing::info!("Starting LAN discovery scan");
    let results = scan_mac_minis(700).await;
    tracing::info!(count = results.len(), "LAN discovery scan completed");
    Ok(results)
}

/// Finds Macs advertising the OrchardStream host (`_orchardpane._tcp`), so the
/// beta overlay can offer a one-click connection instead of an IP address.
#[tauri::command]
async fn discover_orchard_hosts(timeout_ms: Option<u64>) -> Result<Vec<OrchardHost>, String> {
    let timeout = timeout_ms.unwrap_or(1500);
    // mDNS browsing uses a blocking receive loop; keep it off the async worker.
    let results = tauri::async_runtime::spawn_blocking(move || scan_orchard_hosts(timeout))
        .await
        .map_err(|error| format!("discovery scan failed: {error}"))?;
    tracing::info!(
        count = results.len(),
        "OrchardStream discovery scan completed"
    );
    Ok(results)
}

#[tauri::command]
async fn connect_mac(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    mac_id: String,
    host: String,
    port: u16,
    username: Option<String>,
    password: String,
) -> Result<ServerInit, String> {
    if orchardpane_bonjour_discovery::is_local_address(&host) {
        let msg = format!(
            "Refusing to connect to this machine's own display ({host}) to prevent an infinite screen-mirroring loop."
        );
        tracing::warn!(%mac_id, %host, "{msg}");
        return Err(msg);
    }

    tracing::info!(%mac_id, %host, port, "Connecting to peer");
    let creds = Credentials { username, password };
    let engine = Arc::new(Mutex::new(StreamEngine::new(
        1920,
        1080,
        StreamingQualityMode::BalancedAdaptive,
    )));
    let handle = MacSessionHandle::spawn(app, mac_id.clone(), &host, port, &creds, engine)
        .await
        .map_err(|e| {
            tracing::error!(%mac_id, %host, port, error = %e, "Failed to connect to peer");
            e.to_string()
        })?;
    let info = handle.server_init.clone();
    // Insert first, then tear down any previous session outside the lock so a
    // slow shutdown cannot block every other session's commands.
    let previous = state.sessions.lock().await.insert(mac_id.clone(), handle);
    if let Some(old) = previous {
        tracing::info!(%mac_id, "Cleanly disconnecting previous session before replacing on reconnect");
        if let Err(error) = old.cmd_tx.send(SessionCommand::Disconnect).await {
            tracing::debug!(?error, "old.cmd_tx.send failed");
        }
        old.shutdown().await;
    }
    tracing::info!(%mac_id, desktop_name = %info.desktop_name, "Peer connected successfully");
    Ok(info)
}

#[tauri::command]
async fn disconnect_mac(state: tauri::State<'_, AppState>, mac_id: String) -> Result<(), String> {
    tracing::info!(%mac_id, "Disconnect requested");
    let handle = state.sessions.lock().await.remove(&mac_id);
    if let Some(handle) = handle {
        if let Err(e) = handle.cmd_tx.send(SessionCommand::Disconnect).await {
            tracing::warn!(%mac_id, error = %e, "Failed to send disconnect command");
        }
        handle.shutdown().await;
    }
    Ok(())
}

#[tauri::command]
async fn set_terminal_passthrough(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    let mut bridge = state.input_bridge.lock().await;
    bridge.config.swap_ctrl_and_cmd = !enabled;
    tracing::debug!(
        terminal_passthrough = enabled,
        "Updated terminal passthrough mode"
    );
    Ok(())
}

#[tauri::command]
async fn send_windows_key(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    dom_code: String,
    key_char: Option<char>,
    down: bool,
) -> Result<(), String> {
    let keysym = {
        let mut bridge = state.input_bridge.lock().await;
        bridge.process_key_event(&dom_code, key_char, down)
    };
    if let Some(sym) = keysym {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(&mac_id) {
            if let Err(e) = handle
                .cmd_tx
                .send(SessionCommand::KeyEvent { down, keysym: sym })
                .await
            {
                tracing::warn!(%mac_id, error = %e, "Failed to send key event");
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn release_all_keys(state: tauri::State<'_, AppState>, mac_id: String) -> Result<(), String> {
    let actions = {
        let mut bridge = state.input_bridge.lock().await;
        bridge.drain_pressed_keys()
    };
    if !actions.is_empty() {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(&mac_id) {
            for action in actions {
                if let Err(e) = handle
                    .cmd_tx
                    .send(SessionCommand::KeyEvent {
                        down: action.down,
                        keysym: action.keysym,
                    })
                    .await
                {
                    tracing::warn!(%mac_id, error = %e, "Failed to send release key event");
                }
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn stream_frames(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    channel_id: String,
    on_frame: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        handle
            .frame_channels
            .lock()
            .await
            .insert(channel_id, on_frame);
        // The first full frame may have arrived while the viewport was still
        // mounting (and was therefore dropped). Request one more full update so
        // the freshly attached texture is always fully populated.
        handle
            .cmd_tx
            .send(SessionCommand::RefreshFull)
            .await
            .map_err(|e| format!("Session command channel closed: {e}"))?;
        tracing::info!(%mac_id, "Attached binary frame stream channel; requested full refresh");
    }
    Ok(())
}

/// Removes one viewport's frame channel. Called from the viewport's effect
/// cleanup so a detached (or remounted) viewport never receives frames meant
/// for the live one.
#[tauri::command]
async fn detach_frame_stream(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    channel_id: String,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        let removed = handle
            .frame_channels
            .lock()
            .await
            .remove(&channel_id)
            .is_some();
        if removed {
            tracing::debug!(%mac_id, %channel_id, "Detached binary frame stream channel");
        }
    }
    Ok(())
}

#[tauri::command]
async fn set_viewport_capture_active(active: bool) -> Result<(), String> {
    win_keyboard_hook::set_viewport_capture_active(active);
    Ok(())
}

#[tauri::command]
async fn send_pointer_event(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    button_mask: u8,
    x: u16,
    y: u16,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        if let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::PointerEvent { button_mask, x, y })
            .await
        {
            tracing::warn!(%mac_id, error = %e, "Failed to send pointer event");
        }
    }
    Ok(())
}

#[tauri::command]
async fn send_wheel_event(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    x: u16,
    y: u16,
    delta_x: f32,
    delta_y: f32,
) -> Result<(), String> {
    let cmd_tx = {
        let sessions = state.sessions.lock().await;
        sessions.get(&mac_id).map(|h| h.cmd_tx.clone())
    };

    let Some(cmd_tx) = cmd_tx else {
        return Ok(());
    };

    let (initial_x, initial_y) = {
        let mut bridge = state.input_bridge.lock().await;
        bridge.push_wheel_impulse(delta_x, delta_y);
        bridge.step_inertia()
    };

    if initial_x != 0 || initial_y != 0 {
        if let Err(error) = cmd_tx
            .send(SessionCommand::WheelSteps {
                x,
                y,
                steps_x: initial_x,
                steps_y: initial_y,
            })
            .await
        {
            tracing::debug!(?error, "cmd_tx.send failed");
        }
    }

    if state
        .inertia_running
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_ok()
    {
        let bridge = Arc::clone(&state.input_bridge);
        let inertia_running = Arc::clone(&state.inertia_running);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tokio::time::Duration::from_millis(8)).await;
                let (sx, sy) = {
                    let mut b = bridge.lock().await;
                    b.step_inertia()
                };
                if sx == 0 && sy == 0 {
                    inertia_running.store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
                if cmd_tx
                    .send(SessionCommand::WheelSteps {
                        x,
                        y,
                        steps_x: sx,
                        steps_y: sy,
                    })
                    .await
                    .is_err()
                {
                    inertia_running.store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            }
        });
    }

    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct WireFileChunk {
    transfer_id: u32,
    file_name: String,
    offset: u64,
    total_bytes: u64,
    data: Vec<u8>,
    is_last: bool,
}

static TRANSFER_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

#[tauri::command]
#[allow(clippy::cast_sign_loss, clippy::cast_precision_loss)]
async fn transfer_file_to_peer(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    mac_id: String,
    file_name: String,
    data: Vec<u8>,
) -> Result<String, String> {
    use tauri::Emitter;

    let cmd_tx = {
        let sessions = state.sessions.lock().await;
        let handle = sessions
            .get(&mac_id)
            .ok_or_else(|| format!("Peer {mac_id} is not connected"))?;
        if !handle.server_init.desktop_name.contains("OrchardPane") {
            return Err(format!(
                "Peer {mac_id} is running Apple Screen Sharing, which does not support the OrchardPane file-transfer extension"
            ));
        }
        handle.cmd_tx.clone()
    };

    let transfer_id = TRANSFER_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let total_bytes = data.len() as u64;
    let chunk_size = 64 * 1024usize; // 64KB chunks
    let mut offset = 0usize;

    while offset < data.len() || data.is_empty() {
        let end = (offset + chunk_size).min(data.len());
        let chunk_data = if data.is_empty() {
            Vec::new()
        } else {
            data[offset..end].to_vec()
        };
        let is_last = end >= data.len();

        let wire = WireFileChunk {
            transfer_id,
            file_name: file_name.clone(),
            offset: offset as u64,
            total_bytes,
            data: chunk_data,
            is_last,
        };

        let payload = serde_json::to_vec(&wire)
            .map_err(|e| format!("Failed to serialize file chunk: {e}"))?;

        cmd_tx
            .send(SessionCommand::FileChunk(payload))
            .await
            .map_err(|e| format!("Session command channel closed: {e}"))?;

        offset = end;

        let pct = if total_bytes > 0 {
            ((offset as f64 / total_bytes as f64) * 100.0) as u32
        } else {
            100
        };

        if let Err(error) = app.emit(
            "file-transfer-progress",
            serde_json::json!({
                "mac_id": mac_id,
                "file_name": file_name,
                "pct": pct,
                "completed": is_last,
            }),
        ) {
            tracing::debug!(?error, "app.emit failed");
        }

        tokio::task::yield_now().await;

        if is_last {
            break;
        }
    }

    Ok(format!("File {file_name} transferred successfully"))
}

#[tauri::command]
async fn trigger_mac_gesture(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    gesture: MacSystemGesture,
) -> Result<(), String> {
    let chord = MacInputBridge::synthesize_gesture(gesture);
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        if let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::ExecuteChord(chord))
            .await
        {
            tracing::warn!(%mac_id, error = %e, "Failed to send gesture chord");
        }
    }
    Ok(())
}

#[tauri::command]
async fn send_clipboard_to_mac(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    text: String,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        if let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::ClientClipboard(text))
            .await
        {
            tracing::warn!(%mac_id, error = %e, "Failed to send clipboard text");
        }
    }
    Ok(())
}

#[tauri::command]
async fn list_saved_peers() -> Result<Vec<storage::SavedPeerProfile>, String> {
    run_blocking(|| Ok::<_, AppError>(storage::load_saved_peers()))
        .await
        .map_err(String::from)
}

#[tauri::command]
async fn upsert_saved_peer(
    profile: storage::SavedPeerProfile,
    password: Option<String>,
) -> Result<storage::SavedPeerProfile, String> {
    let profile = run_blocking(move || {
        let mut profile = profile;
        if let Some(pwd) = password {
            if !pwd.is_empty() {
                storage::save_keyring_password(&profile.id, &pwd)?;
                profile.has_saved_password = true;
            }
        }
        let mut peers = storage::load_saved_peers();
        if let Some(idx) = peers.iter().position(|p| p.id == profile.id) {
            peers[idx] = profile.clone();
        } else {
            peers.push(profile.clone());
        }
        storage::save_saved_peers(&peers)?;
        Ok(profile)
    })
    .await
    .map_err(String::from)?;
    tracing::info!(peer_id = %profile.id, name = %profile.name, "Upserted saved peer profile");
    Ok(profile)
}

#[tauri::command]
async fn remove_saved_peer(
    state: tauri::State<'_, AppState>,
    peer_id: String,
) -> Result<(), String> {
    let handle = state.sessions.lock().await.remove(&peer_id);
    if let Some(handle) = handle {
        if let Err(error) = handle.cmd_tx.send(SessionCommand::Disconnect).await {
            tracing::debug!(?error, "handle.cmd_tx.send failed");
        }
        handle.shutdown().await;
    }
    let log_peer_id = peer_id.clone();
    run_blocking(move || {
        let mut peers = storage::load_saved_peers();
        peers.retain(|p| p.id != peer_id);
        storage::save_saved_peers(&peers)?;
        if let Err(error) = storage::delete_keyring_password(&peer_id) {
            tracing::warn!(?error, "storage::delete_keyring_password failed");
        }
        Ok(())
    })
    .await
    .map_err(String::from)?;
    tracing::info!(%log_peer_id, "Removed saved peer profile and closed any active session");
    Ok(())
}

#[tauri::command]
async fn get_saved_password(peer_id: String) -> Result<Option<String>, String> {
    run_blocking(move || storage::get_keyring_password(&peer_id))
        .await
        .map_err(String::from)
}

#[tauri::command]
async fn list_local_displays() -> Result<Vec<DisplayInfo>, String> {
    // Display enumeration is a synchronous Win32/AppKit walk.
    run_blocking(|| Ok::<_, AppError>(HostManager::list_displays()))
        .await
        .map_err(String::from)
}

#[tauri::command]
async fn start_hosting(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    req: StartHostRequest,
) -> Result<HostStatus, String> {
    if !host_supported() {
        tracing::warn!("start_hosting rejected: no screen capture backend on this OS");
        return Err(HOST_UNSUPPORTED_MESSAGE.to_string());
    }

    #[cfg(target_os = "windows")]
    let hwnd = window.hwnd().map_or(0, |h| h.0 as isize);
    #[cfg(not(target_os = "windows"))]
    let hwnd = 0isize;

    state
        .host
        .start_hosting(app, req, hwnd)
        .await
        .map_err(String::from)
}

const HOST_UNSUPPORTED_MESSAGE: &str =
    "Screen sharing from this app is only available on Windows for now. \
On macOS, run the orchardpane-host CLI (macos-host/) and connect to it from here.";

/// Only Windows has a real capture backend; elsewhere `screen-capture` returns synthetic frames.
fn host_supported() -> bool {
    cfg!(target_os = "windows")
}

#[tauri::command]
async fn is_host_supported() -> Result<bool, String> {
    Ok(host_supported())
}

#[tauri::command]
async fn stop_hosting(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.host.stop_hosting().await.map_err(String::from)
}

#[tauri::command]
async fn get_host_status(state: tauri::State<'_, AppState>) -> Result<HostStatus, String> {
    Ok(state.host.get_status().await)
}

#[tauri::command]
fn get_host_addresses() -> Vec<orchardpane_bonjour_discovery::HostAddressInfo> {
    orchardpane_bonjour_discovery::get_host_addresses()
}

#[tauri::command]
async fn kick_guest(state: tauri::State<'_, AppState>, guest_id: String) -> Result<(), String> {
    state.host.kick_guest(&guest_id).await.map_err(String::from)
}

#[tauri::command]
async fn set_guest_permission(
    state: tauri::State<'_, AppState>,
    guest_id: String,
    view_only: bool,
) -> Result<(), String> {
    state
        .host
        .set_guest_permission(&guest_id, view_only)
        .await
        .map_err(String::from)
}

#[tauri::command]
async fn set_streaming_quality_mode(
    state: tauri::State<'_, AppState>,
    mac_id: Option<String>,
    mode: StreamingQualityMode,
) -> Result<(), String> {
    let mode_str = format!("{mode:?}");
    if let Some(ref id) = mac_id {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(id) {
            {
                let mut engine = handle.stream_engine.lock().await;
                engine.set_quality_mode(mode);
            }
            if let Err(e) = handle
                .cmd_tx
                .send(SessionCommand::SetQualityMode(mode_str.clone()))
                .await
            {
                tracing::warn!(mac_id = %id, error = %e, "Failed to send SetQualityMode to session");
            }
        }
    } else {
        {
            let mut engine = state.stream_engine.lock().await;
            engine.set_quality_mode(mode);
        }
        let sessions = state.sessions.lock().await;
        for (id, handle) in sessions.iter() {
            {
                let mut engine = handle.stream_engine.lock().await;
                engine.set_quality_mode(mode);
            }
            if let Err(e) = handle
                .cmd_tx
                .send(SessionCommand::SetQualityMode(mode_str.clone()))
                .await
            {
                tracing::warn!(mac_id = %id, error = %e, "Failed to send SetQualityMode to session");
            }
        }
    }
    tracing::info!(?mode, ?mac_id, "Streaming quality mode updated");
    Ok(())
}

#[tauri::command]
async fn get_streaming_metrics(
    state: tauri::State<'_, AppState>,
    mac_id: Option<String>,
) -> Result<StreamingMetrics, String> {
    if let Some(ref id) = mac_id {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(id) {
            let mut engine = handle.stream_engine.lock().await;
            // Refresh the telemetry window on read so FPS and throughput
            // decay to zero instead of freezing at the last frame's values.
            engine.tick();
            return Ok(engine.get_metrics());
        }
    }
    let mut engine = state.stream_engine.lock().await;
    engine.tick();
    Ok(engine.get_metrics())
}

#[tauri::command]
async fn report_qos_feedback(
    state: tauri::State<'_, AppState>,
    mac_id: Option<String>,
    feedback: ControlMessage,
) -> Result<(), String> {
    if let Some(ref id) = mac_id {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(id) {
            let mut engine = handle.stream_engine.lock().await;
            engine.handle_qos_feedback(&feedback);
            return Ok(());
        }
    }
    let mut engine = state.stream_engine.lock().await;
    engine.handle_qos_feedback(&feedback);
    Ok(())
}
#[tauri::command]
async fn switch_remote_display(
    state: tauri::State<'_, AppState>,
    mac_id: String,
    display_id: u32,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        handle
            .cmd_tx
            .send(SessionCommand::SwitchDisplay(display_id))
            .await
            .map_err(|e| format!("Failed to send SwitchDisplay command: {e}"))?;
        Ok(())
    } else {
        Err(format!("Peer {mac_id} is not connected"))
    }
}

#[tauri::command]
async fn switch_host_display(
    state: tauri::State<'_, AppState>,
    display_id: u32,
) -> Result<(), String> {
    state
        .host
        .switch_display(display_id)
        .await
        .map_err(String::from)
}

#[tauri::command]
async fn send_host_clipboard(
    state: tauri::State<'_, AppState>,
    text: String,
) -> Result<(), String> {
    state
        .host
        .send_host_clipboard(text)
        .await
        .map_err(String::from)
}

fn main() {
    #[cfg(target_os = "windows")]
    if let Some(args) = orchardpane_windows_host::parse_wgc_worker_args() {
        if let Err(e) = orchardpane_windows_host::capture::run_wgc_worker(
            args.monitor,
            args.fps,
            args.codec,
            args.bitrate_bps,
            args.width,
            args.height,
            args.epoch_us,
            args.worker_port,
            args.encode_quality,
        ) {
            eprintln!("WGC worker error: {e}");
        }
        return;
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "orchardpane=debug,info".into()),
        )
        .with_target(true)
        .init();

    tracing::info!("Initializing OrchardPane runtime");
    app_log::append(&format!("app started pid={}", std::process::id()));

    if let Err(e) = tauri::Builder::default()
        .plugin(tauri_plugin_macos_fps::init())
        .setup(|app| {
            win_keyboard_hook::init_keyboard_hook(app.handle().clone());
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main") {
                window.on_window_event(|event| {
                    if matches!(event, tauri::WindowEvent::Moved(_)) {
                        crate::native_video::refresh_frame();
                    }
                });
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                let marker = std::env::temp_dir().join("orchard-auto-stream");
                let auto_stream = std::env::var("ORCHARD_AUTO_STREAM")
                    .is_ok_and(|value| value == "1")
                    || marker.exists()
                    || std::path::Path::new("/tmp/orchard-auto-stream").exists();
                app_log::append(&format!("setup auto_stream={auto_stream}"));
                if auto_stream {
                    if let Some(window) = app.get_webview_window("main") {
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_secs(3));
                            crate::app_log::append("auto-stream: dispatching DOM event");
                            for _ in 0..3 {
                                if let Err(error) = window.eval(
                                    "window.dispatchEvent(new CustomEvent('orchard-open-stream'))",
                                ) {
                                    tracing::debug!(?error, "window.eval failed");
                                }
                                std::thread::sleep(std::time::Duration::from_secs(3));
                            }
                            std::thread::sleep(std::time::Duration::from_secs(2));
                            #[cfg(target_os = "macos")]
                            {
                                crate::app_log::append("auto-stream: posting AppKit input probe");
                                crate::native_video::post_test_input(&window);
                            }
                            std::thread::sleep(std::time::Duration::from_secs(1));
                            crate::app_log::append("auto-stream: dispatching DOM pointer probe");
                            let script = r"
(() => {
  const canvas = document.querySelector('canvas');
  if (!canvas) return;
  const rect = canvas.getBoundingClientRect();
  const x = rect.left + rect.width * 0.5;
  const y = rect.top + rect.height * 0.5;
  const make = (type, buttons) => new PointerEvent(type, {
    bubbles: true, cancelable: true, composed: true,
    clientX: x, clientY: y, screenX: x, screenY: y,
    button: 0, buttons, pointerId: 7, pointerType: 'mouse',
    isPrimary: true, width: 1, height: 1, pressure: buttons ? 0.5 : 0
  });
  canvas.dispatchEvent(make('pointermove', 0));
  canvas.dispatchEvent(make('pointerdown', 1));
  canvas.dispatchEvent(make('pointerup', 0));
})();
";
                            if let Err(error) = window.eval(script) {
                                tracing::debug!(?error, "window.eval failed");
                            }
                        });
                    } else {
                        app_log::append("auto-stream: main webview not found");
                    }
                }
            }
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main") {
                if let Ok(hwnd) = window.hwnd() {
                    if !exclude_window_from_capture(hwnd.0 as isize, true) {
                        tracing::warn!("could not exclude the app window from screen capture");
                    }
                }
            }
            Ok(())
        })
        .manage(AppState {
            sessions: Mutex::new(HashMap::new()),
            input_bridge: Arc::new(Mutex::new(MacInputBridge::new(MacInputConfig::default()))),
            host: HostManager::new(),
            stream_engine: Arc::new(Mutex::new(StreamEngine::new(
                1920,
                1080,
                StreamingQualityMode::BalancedAdaptive,
            ))),
            inertia_running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        })
        .manage(stream_client::StreamManager::default())
        .invoke_handler(tauri::generate_handler![
            discover_macs,
            connect_mac,
            disconnect_mac,
            set_terminal_passthrough,
            send_windows_key,
            release_all_keys,
            set_viewport_capture_active,
            stream_frames,
            detach_frame_stream,
            send_pointer_event,
            send_wheel_event,
            trigger_mac_gesture,
            send_clipboard_to_mac,
            list_saved_peers,
            upsert_saved_peer,
            remove_saved_peer,
            get_saved_password,
            list_local_displays,
            is_host_supported,
            start_hosting,
            stop_hosting,
            get_host_status,
            get_host_addresses,
            kick_guest,
            set_guest_permission,
            set_streaming_quality_mode,
            get_streaming_metrics,
            report_qos_feedback,
            transfer_file_to_peer,
            switch_remote_display,
            switch_host_display,
            send_host_clipboard,
            discover_orchard_hosts,
            stream_client::connect_orchard_stream,
            stream_client::disconnect_orchard_stream,
            stream_client::set_orchard_audio,
            stream_client::request_orchard_clipboard,
            stream_client::send_orchard_clipboard,
            stream_client::write_local_clipboard,
            stream_client::get_orchard_stream_metrics,
            stream_client::save_debug_frame,
            stream_client::start_orchard_windows_host,
            stream_client::stop_orchard_windows_host,
            stream_client::orchard_windows_host_running,
            stream_client::send_orchard_pointer,
            stream_client::send_orchard_key,
            stream_client::send_orchard_keysym,
            stream_client::send_orchard_gamepad,
            stream_client::request_orchard_keyframe,
            stream_client::set_orchard_bitrate,
            native_video::enable_native_video,
            native_video::set_native_video_frame,
            native_video::disable_native_video,
            native_video::set_native_relative,
            native_video::native_video_stats,
            native_video::native_video_supports_codec,
            app_log::ui_trace,
            app_log::stream_test_config,
            app_log::stream_default_host,
        ])
        .run(tauri::generate_context!())
    {
        tracing::error!(error = %e, "Fatal error running OrchardPane Tauri application");
    }
}
