#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod host;
mod session;
mod storage;
mod win_keyboard_hook;

use std::collections::HashMap;
use tokio::sync::Mutex;

use host::{HostManager, HostStatus, StartHostRequest};
use orchardpane_bonjour_discovery::{scan_mac_minis, DiscoveredMac};
use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig, MacSystemGesture};
use orchardpane_orchard_stream::{
    ControlMessage, StreamEngine, StreamingMetrics, StreamingQualityMode,
};
use orchardpane_rfb_protocol::{Credentials, ServerInit};
use orchardpane_screen_capture::DisplayInfo;
use session::{MacSessionHandle, SessionCommand};

#[derive(Debug)]
struct AppState {
    sessions: Mutex<HashMap<String, MacSessionHandle>>,
    input_bridge: Mutex<MacInputBridge>,
    host: HostManager,
    stream_engine: Mutex<StreamEngine>,
}

#[tauri::command]
async fn discover_macs() -> Result<Vec<DiscoveredMac>, String> {
    tracing::info!("Starting LAN discovery scan");
    let results = scan_mac_minis(700).await;
    tracing::info!(count = results.len(), "LAN discovery scan completed");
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
    let handle = MacSessionHandle::spawn(app, mac_id.clone(), &host, port, &creds)
        .await
        .map_err(|e| {
            tracing::error!(%mac_id, %host, port, error = %e, "Failed to connect to peer");
            e.to_string()
        })?;
    let info = handle.server_init.clone();
    {
        let mut sessions = state.sessions.lock().await;
        if let Some(old) = sessions.remove(&mac_id) {
            tracing::info!(%mac_id, "Cleanly disconnecting previous session before replacing on reconnect");
            let _ = old.cmd_tx.send(SessionCommand::Disconnect).await;
        }
        sessions.insert(mac_id.clone(), handle);
    }
    tracing::info!(%mac_id, desktop_name = %info.desktop_name, "Peer connected successfully");
    Ok(info)
}

#[tauri::command]
async fn disconnect_mac(state: tauri::State<'_, AppState>, mac_id: String) -> Result<(), String> {
    tracing::info!(%mac_id, "Disconnect requested");
    if let Some(handle) = state.sessions.lock().await.remove(&mac_id) {
        if let Err(e) = handle.cmd_tx.send(SessionCommand::Disconnect).await {
            tracing::warn!(%mac_id, error = %e, "Failed to send disconnect command");
        }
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
    on_frame: tauri::ipc::Channel<tauri::ipc::InvokeResponseBody>,
) -> Result<(), String> {
    let sessions = state.sessions.lock().await;
    if let Some(handle) = sessions.get(&mac_id) {
        *handle.frame_channel.lock().await = Some(on_frame);
        tracing::info!(%mac_id, "Attached binary frame stream channel to peer session");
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
    let (steps_x, steps_y) = {
        let mut bridge = state.input_bridge.lock().await;
        bridge.push_wheel_impulse(delta_x, delta_y);
        bridge.step_inertia()
    };
    if steps_x != 0 || steps_y != 0 {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(&mac_id) {
            if let Err(e) = handle
                .cmd_tx
                .send(SessionCommand::WheelSteps {
                    x,
                    y,
                    steps_x,
                    steps_y,
                })
                .await
            {
                tracing::warn!(%mac_id, error = %e, "Failed to send wheel steps");
            }
        }
    }
    Ok(())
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
    Ok(storage::load_saved_peers())
}

#[tauri::command]
async fn upsert_saved_peer(
    mut profile: storage::SavedPeerProfile,
    password: Option<String>,
) -> Result<storage::SavedPeerProfile, String> {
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
    tracing::info!(peer_id = %profile.id, name = %profile.name, "Upserted saved peer profile");
    Ok(profile)
}

#[tauri::command]
async fn remove_saved_peer(peer_id: String) -> Result<(), String> {
    let mut peers = storage::load_saved_peers();
    peers.retain(|p| p.id != peer_id);
    storage::save_saved_peers(&peers)?;
    let _ = storage::delete_keyring_password(&peer_id);
    tracing::info!(%peer_id, "Removed saved peer profile");
    Ok(())
}

#[tauri::command]
async fn get_saved_password(peer_id: String) -> Result<Option<String>, String> {
    storage::get_keyring_password(&peer_id)
}

#[tauri::command]
async fn list_local_displays() -> Result<Vec<DisplayInfo>, String> {
    Ok(HostManager::list_displays())
}

#[tauri::command]
async fn start_hosting(
    window: tauri::Window,
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    req: StartHostRequest,
) -> Result<HostStatus, String> {
    #[cfg(target_os = "windows")]
    let hwnd = window.hwnd().map_or(0, |h| h.0 as isize);
    #[cfg(not(target_os = "windows"))]
    let hwnd = 0isize;

    state.host.start_hosting(app, req, hwnd).await
}

#[tauri::command]
async fn stop_hosting(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.host.stop_hosting().await
}

#[tauri::command]
async fn get_host_status(state: tauri::State<'_, AppState>) -> Result<HostStatus, String> {
    Ok(state.host.get_status().await)
}

#[tauri::command]
async fn kick_guest(state: tauri::State<'_, AppState>, guest_id: String) -> Result<(), String> {
    state.host.kick_guest(&guest_id).await
}

#[tauri::command]
async fn set_guest_permission(
    state: tauri::State<'_, AppState>,
    guest_id: String,
    view_only: bool,
) -> Result<(), String> {
    state.host.set_guest_permission(&guest_id, view_only).await
}

#[tauri::command]
async fn set_streaming_quality_mode(
    state: tauri::State<'_, AppState>,
    mode: StreamingQualityMode,
) -> Result<(), String> {
    let mut engine = state.stream_engine.lock().await;
    engine.set_quality_mode(mode);
    tracing::info!(?mode, "Streaming quality mode updated");
    Ok(())
}

#[tauri::command]
async fn get_streaming_metrics(
    state: tauri::State<'_, AppState>,
) -> Result<StreamingMetrics, String> {
    let engine = state.stream_engine.lock().await;
    Ok(engine.get_metrics())
}

#[tauri::command]
async fn report_qos_feedback(
    state: tauri::State<'_, AppState>,
    feedback: ControlMessage,
) -> Result<(), String> {
    let mut engine = state.stream_engine.lock().await;
    engine.handle_qos_feedback(&feedback);
    Ok(())
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "orchardpane=debug,info".into()),
        )
        .with_target(true)
        .init();

    tracing::info!("Initializing OrchardPane runtime");

    win_keyboard_hook::init_keyboard_hook();

    if let Err(e) = tauri::Builder::default()
        .manage(AppState {
            sessions: Mutex::new(HashMap::new()),
            input_bridge: Mutex::new(MacInputBridge::new(MacInputConfig::default())),
            host: HostManager::new(),
            stream_engine: Mutex::new(StreamEngine::new(
                1920,
                1080,
                StreamingQualityMode::BalancedAdaptive,
            )),
        })
        .invoke_handler(tauri::generate_handler![
            discover_macs,
            connect_mac,
            disconnect_mac,
            set_terminal_passthrough,
            send_windows_key,
            release_all_keys,
            set_viewport_capture_active,
            stream_frames,
            send_pointer_event,
            send_wheel_event,
            trigger_mac_gesture,
            send_clipboard_to_mac,
            list_saved_peers,
            upsert_saved_peer,
            remove_saved_peer,
            get_saved_password,
            list_local_displays,
            start_hosting,
            stop_hosting,
            get_host_status,
            kick_guest,
            set_guest_permission,
            set_streaming_quality_mode,
            get_streaming_metrics,
            report_qos_feedback,
        ])
        .run(tauri::generate_context!())
    {
        tracing::error!(error = %e, "Fatal error running OrchardPane Tauri application");
    }
}
