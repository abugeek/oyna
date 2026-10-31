#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_log;
mod device;
mod host;
mod native_video;
mod storage;
mod stream_client;
mod win_keyboard_hook;

use std::sync::Arc;
use tokio::sync::Mutex;

use device::DeviceState;
use host::{HostManager, HostStatus, StartHostRequest};
use orchardpane_bonjour_discovery::{scan_orchard_hosts, OrchardHost};
use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig};
use orchardpane_screen_capture::{exclude_window_from_capture, DisplayInfo};
use tauri::Manager;

#[derive(Debug)]
struct AppState {
    input_bridge: Arc<Mutex<MacInputBridge>>,
    host: HostManager,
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
async fn set_viewport_capture_active(active: bool) -> Result<(), String> {
    win_keyboard_hook::set_viewport_capture_active(active);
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
    if let Err(error) = storage::delete_keyring_password(&peer_id) {
        tracing::warn!(?error, "storage::delete_keyring_password failed");
    }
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
    devices: tauri::State<'_, DeviceState>,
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

    state.host.start_hosting(app, &devices, req, hwnd).await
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
    state.host.stop_hosting().await
}

#[tauri::command]
async fn get_host_status(state: tauri::State<'_, AppState>) -> Result<HostStatus, String> {
    Ok(state.host.get_status().await)
}

/// Lets a new device pair by comparing a code for the next two minutes.
#[tauri::command]
async fn open_host_device_pairing(state: tauri::State<'_, AppState>) -> Result<HostStatus, String> {
    state.host.open_device_pairing().await?;
    Ok(state.host.get_status().await)
}

#[tauri::command]
async fn close_host_device_pairing(
    state: tauri::State<'_, AppState>,
) -> Result<HostStatus, String> {
    state.host.close_device_pairing().await?;
    Ok(state.host.get_status().await)
}

#[tauri::command]
fn get_host_addresses() -> Vec<orchardpane_bonjour_discovery::HostAddressInfo> {
    orchardpane_bonjour_discovery::get_host_addresses()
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
                    exclude_window_from_capture(hwnd.0 as isize, false);
                }
            }
            Ok(())
        })
        .manage(AppState {
            input_bridge: Arc::new(Mutex::new(MacInputBridge::new(MacInputConfig::default()))),
            host: HostManager::new(),
        })
        .manage(DeviceState::default())
        .manage(stream_client::StreamManager::default())
        .invoke_handler(tauri::generate_handler![
            set_terminal_passthrough,
            set_viewport_capture_active,
            list_saved_peers,
            upsert_saved_peer,
            remove_saved_peer,
            get_saved_password,
            list_local_displays,
            is_host_supported,
            start_hosting,
            stop_hosting,
            get_host_status,
            open_host_device_pairing,
            close_host_device_pairing,
            get_host_addresses,
            discover_orchard_hosts,
            device::pair_orchard_device,
            device::answer_device_pairing,
            device::list_device_trust,
            device::revoke_device,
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
            stream_client::send_orchard_gesture,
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
