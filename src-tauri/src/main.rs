#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod session;

use std::collections::HashMap;
use tokio::sync::Mutex;

use orchardpane_bonjour_discovery::{scan_mac_minis, DiscoveredMac};
use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig, MacSystemGesture};
use orchardpane_rfb_protocol::{Credentials, ServerInit};
use session::{MacSessionHandle, SessionCommand};

struct AppState {
    sessions: Mutex<HashMap<String, MacSessionHandle>>,
    input_bridge: Mutex<MacInputBridge>,
}

#[tauri::command]
async fn discover_macs() -> Result<Vec<DiscoveredMac>, String> {
    Ok(scan_mac_minis(700).await)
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
    let creds = Credentials { username, password };
    let handle = MacSessionHandle::spawn(app, mac_id.clone(), &host, port, &creds)
        .await
        .map_err(|e| e.to_string())?;
    let info = handle.server_init.clone();
    state.sessions.lock().await.insert(mac_id, handle);
    Ok(info)
}

#[tauri::command]
async fn disconnect_mac(state: tauri::State<'_, AppState>, mac_id: String) -> Result<(), String> {
    if let Some(handle) = state.sessions.lock().await.remove(&mac_id) {
        let _ = handle.cmd_tx.send(SessionCommand::Disconnect).await;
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
        let bridge = state.input_bridge.lock().await;
        bridge.translate_windows_key(&dom_code, key_char)
    };
    if let Some(sym) = keysym {
        let sessions = state.sessions.lock().await;
        if let Some(handle) = sessions.get(&mac_id) {
            let _ = handle
                .cmd_tx
                .send(SessionCommand::KeyEvent { down, keysym: sym })
                .await;
        }
    }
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
        let _ = handle
            .cmd_tx
            .send(SessionCommand::PointerEvent { button_mask, x, y })
            .await;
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
            let _ = handle
                .cmd_tx
                .send(SessionCommand::WheelSteps {
                    x,
                    y,
                    steps_x,
                    steps_y,
                })
                .await;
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
        for step in chord {
            let _ = handle
                .cmd_tx
                .send(SessionCommand::KeyEvent {
                    down: step.down,
                    keysym: step.keysym,
                })
                .await;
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
        let _ = handle
            .cmd_tx
            .send(SessionCommand::ClientClipboard(text))
            .await;
    }
    Ok(())
}

fn main() {
    tauri::Builder::default()
        .manage(AppState {
            sessions: Mutex::new(HashMap::new()),
            input_bridge: Mutex::new(MacInputBridge::new(MacInputConfig::default())),
        })
        .invoke_handler(tauri::generate_handler![
            discover_macs,
            connect_mac,
            disconnect_mac,
            set_terminal_passthrough,
            send_windows_key,
            send_pointer_event,
            send_wheel_event,
            trigger_mac_gesture,
            send_clipboard_to_mac,
        ])
        .run(tauri::generate_context!())
        .expect("error while running OrchardPane Tauri application");
}
