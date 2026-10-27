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
    DiscoveredMac, OrchardHost, scan_mac_minis, scan_orchard_hosts,
};
use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig, MacSystemGesture};
use orchardpane_orchard_stream::{
    ControlMessage, StreamEngine, StreamingMetrics, StreamingQualityMode,
};
use orchardpane_rfb_protocol::{Credentials, ServerInit};
use orchardpane_screen_capture::DisplayInfo;
#[cfg(target_os = "windows")]
use orchardpane_screen_capture::exclude_window_from_capture;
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
        if let Some(handle) = sessions.get(&mac_id)
            && let Err(e) = handle
                .cmd_tx
                .send(SessionCommand::KeyEvent { down, keysym: sym })
                .await
        {
            tracing::warn!(%mac_id, error = %e, "Failed to send key event");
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
    if let Some(handle) = sessions.get(&mac_id)
        && let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::PointerEvent { button_mask, x, y })
            .await
    {
        tracing::warn!(%mac_id, error = %e, "Failed to send pointer event");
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

    if (initial_x != 0 || initial_y != 0)
        && let Err(error) = cmd_tx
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

/// One `FileChunk` frame on the OrchardPane file-transfer extension.
///
/// The data is borrowed so the streaming loop does not copy every 64 KiB chunk
/// into a fresh `Vec` before serialising it.
#[derive(serde::Serialize)]
struct WireFileChunk<'a> {
    transfer_id: u32,
    file_name: &'a str,
    offset: u64,
    total_bytes: u64,
    data: &'a [u8],
    is_last: bool,
}

/// Chunk size for the `FileChunk` wire frames. The Mac side reassembles by
/// `offset`, so this is independent of how the bytes reached the shell.
const FILE_CHUNK_BYTES: usize = 64 * 1024;

/// Header carrying the target peer id for the raw-body upload command.
const MAC_ID_HEADER: &str = "x-orchard-mac-id";
/// Header carrying the destination file name for the raw-body upload command.
///
/// Header values are ASCII, so the name is percent-encoded UTF-8
/// (`encodeURIComponent` on the UI side). `+` is *not* treated as a space:
/// these are URI components, not form fields.
const FILE_NAME_HEADER: &str = "x-orchard-file-name";

static TRANSFER_COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Resolves the session command channel for `mac_id` and rejects peers that do
/// not speak the OrchardPane file-transfer extension.
async fn file_transfer_channel(
    state: &tauri::State<'_, AppState>,
    mac_id: &str,
) -> Result<tokio::sync::mpsc::Sender<SessionCommand>, AppError> {
    let sessions = state.sessions.lock().await;
    let handle = sessions
        .get(mac_id)
        .ok_or_else(|| AppError::Message(format!("Peer {mac_id} is not connected")))?;
    if !handle.server_init.desktop_name.contains("OrchardPane") {
        return Err(AppError::Message(format!(
            "Peer {mac_id} is running Apple Screen Sharing, which does not support the OrchardPane file-transfer extension"
        )));
    }
    Ok(handle.cmd_tx.clone())
}

/// Percent-decodes a UTF-8 header value, returning `None` for malformed escapes
/// or non-UTF-8 output.
fn percent_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = value.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// Validates and decodes the raw-body upload headers.
fn transfer_metadata(
    mac_id: Option<&str>,
    file_name: Option<&str>,
) -> Result<(String, String), AppError> {
    let decode = |raw: Option<&str>, header: &str| -> Result<String, AppError> {
        let raw = raw.ok_or_else(|| AppError::Message(format!("missing {header} header")))?;
        let value = percent_decode(raw).ok_or_else(|| {
            AppError::Message(format!("{header} header is not percent-encoded UTF-8"))
        })?;
        if value.is_empty() {
            return Err(AppError::Message(format!("{header} header is empty")));
        }
        Ok(value)
    };

    Ok((
        decode(mac_id, MAC_ID_HEADER)?,
        decode(file_name, FILE_NAME_HEADER)?,
    ))
}

/// Streams `data` to the peer as `FileChunk` commands, reporting progress after
/// every chunk through `on_progress(percent, completed)`.
///
/// Both IPC entry points share this loop so the wire format, chunking and
/// progress semantics cannot drift. `data.chunks` yields nothing for an empty
/// slice, so an empty file still sends exactly one final empty chunk (that is
/// how the Mac side learns about zero-byte files).
async fn stream_file_to_peer<F>(
    cmd_tx: &tokio::sync::mpsc::Sender<SessionCommand>,
    file_name: &str,
    data: &[u8],
    mut on_progress: F,
) -> Result<(), AppError>
where
    F: FnMut(u32, bool),
{
    let transfer_id = TRANSFER_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let total_bytes = data.len() as u64;
    let mut offset = 0usize;
    let mut chunks = data.chunks(FILE_CHUNK_BYTES);

    loop {
        let (chunk, is_last) = match chunks.next() {
            Some(chunk) => {
                let end = offset + chunk.len();
                (chunk, end >= data.len())
            }
            // Zero-byte file: one empty terminal chunk, as before.
            None if offset == 0 => (&[][..], true),
            None => break,
        };

        // The chunk payload is serialised straight from `chunk`, so the peer
        // protocol stays the same JSON frame it has always been.
        let payload = serde_json::to_vec(&WireFileChunk {
            transfer_id,
            file_name,
            offset: offset as u64,
            total_bytes,
            data: chunk,
            is_last,
        })
        .map_err(|error| AppError::Message(format!("Failed to serialize file chunk: {error}")))?;

        cmd_tx
            .send(SessionCommand::FileChunk(payload))
            .await
            .map_err(|error| {
                AppError::Message(format!("Session command channel closed: {error}"))
            })?;

        offset += chunk.len();

        let pct = if total_bytes == 0 {
            100
        } else {
            ((offset as u128 * 100) / u128::from(total_bytes)) as u32
        };
        on_progress(pct, is_last);

        tokio::task::yield_now().await;

        if is_last {
            break;
        }
    }

    Ok(())
}

#[tauri::command]
async fn transfer_file_to_peer(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    mac_id: String,
    file_name: String,
    data: Vec<u8>,
) -> Result<String, String> {
    use tauri::Emitter;

    transfer_file_to_peer_impl(&state, &mac_id, &file_name, &data, |pct, completed| {
        drop_progress(app.emit(
            "file-transfer-progress",
            serde_json::json!({
                "mac_id": mac_id,
                "file_name": file_name,
                "pct": pct,
                "completed": completed,
            }),
        ));
    })
    .await
    .map_err(String::from)
}

/// Uploads a file through the raw IPC body instead of a JSON `number[]`.
///
/// Tauri serialises command arguments as JSON, so the legacy command turns a
/// 10 MiB file into ~10M JSON numbers (~40 MiB of text) that the webview has to
/// encode and the shell has to parse. This variant takes the bytes as the
/// request body (`Uint8Array`/`ArrayBuffer`) and the two strings as
/// percent-encoded headers; the peer wire protocol is unchanged.
#[tauri::command]
async fn transfer_file_to_peer_bytes(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<String, String> {
    use tauri::Emitter;

    transfer_file_to_peer_bytes_impl(&state, &request, |mac_id, file_name, pct, completed| {
        drop_progress(app.emit(
            "file-transfer-progress",
            serde_json::json!({
                "mac_id": mac_id,
                "file_name": file_name,
                "pct": pct,
                "completed": completed,
            }),
        ));
    })
    .await
    .map_err(String::from)
}

/// Logs an event-emit failure without turning a completed transfer into an
/// error: the bytes are already on their way to the Mac.
fn drop_progress(result: tauri::Result<()>) {
    if let Err(error) = result {
        tracing::debug!(?error, "app.emit failed");
    }
}

async fn transfer_file_to_peer_impl<F>(
    state: &tauri::State<'_, AppState>,
    mac_id: &str,
    file_name: &str,
    data: &[u8],
    on_progress: F,
) -> Result<String, AppError>
where
    F: FnMut(u32, bool),
{
    let cmd_tx = file_transfer_channel(state, mac_id).await?;
    stream_file_to_peer(&cmd_tx, file_name, data, on_progress).await?;
    Ok(format!("File {file_name} transferred successfully"))
}

async fn transfer_file_to_peer_bytes_impl<F>(
    state: &tauri::State<'_, AppState>,
    request: &tauri::ipc::Request<'_>,
    mut on_progress: F,
) -> Result<String, AppError>
where
    F: FnMut(&str, &str, u32, bool),
{
    let headers = request.headers();
    let (mac_id, file_name) = transfer_metadata(
        headers
            .get(MAC_ID_HEADER)
            .and_then(|value| value.to_str().ok()),
        headers
            .get(FILE_NAME_HEADER)
            .and_then(|value| value.to_str().ok()),
    )?;

    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(AppError::Message(
            "transfer_file_to_peer_bytes expects a raw body (Uint8Array); send JSON arguments to transfer_file_to_peer"
                .to_string(),
        ));
    };

    let cmd_tx = file_transfer_channel(state, &mac_id).await?;
    stream_file_to_peer(&cmd_tx, &file_name, data, |pct, completed| {
        on_progress(&mac_id, &file_name, pct, completed);
    })
    .await?;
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
    if let Some(handle) = sessions.get(&mac_id)
        && let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::ExecuteChord(chord))
            .await
    {
        tracing::warn!(%mac_id, error = %e, "Failed to send gesture chord");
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
    if let Some(handle) = sessions.get(&mac_id)
        && let Err(e) = handle
            .cmd_tx
            .send(SessionCommand::ClientClipboard(text))
            .await
    {
        tracing::warn!(%mac_id, error = %e, "Failed to send clipboard text");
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
        if let Some(pwd) = password
            && !pwd.is_empty()
        {
            storage::save_keyring_password(&profile.id, &pwd)?;
            profile.has_saved_password = true;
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
    let hwnd = {
        let _ = window;
        0isize
    };

    state
        .host
        .start_hosting(app, req, hwnd)
        .await
        .map_err(String::from)
}

const HOST_UNSUPPORTED_MESSAGE: &str = "Screen sharing from this app is only available on Windows for now. \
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
async fn rotate_host_pin(state: tauri::State<'_, AppState>) -> Result<(), String> {
    state.host.rotate_host_pin().await.map_err(String::from)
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
                    match app.get_webview_window("main") {
                        Some(window) => {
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
                                    crate::app_log::append(
                                        "auto-stream: posting AppKit input probe",
                                    );
                                    crate::native_video::post_test_input(&window);
                                }
                                std::thread::sleep(std::time::Duration::from_secs(1));
                                crate::app_log::append(
                                    "auto-stream: dispatching DOM pointer probe",
                                );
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
                        }
                        _ => {
                            app_log::append("auto-stream: main webview not found");
                        }
                    }
                }
            }
            #[cfg(target_os = "windows")]
            if let Some(window) = app.get_webview_window("main")
                && let Ok(hwnd) = window.hwnd()
                && !exclude_window_from_capture(hwnd.0 as isize, true)
            {
                tracing::warn!("could not exclude the app window from screen capture");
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
            rotate_host_pin,
            get_host_addresses,
            kick_guest,
            set_guest_permission,
            set_streaming_quality_mode,
            get_streaming_metrics,
            report_qos_feedback,
            transfer_file_to_peer,
            transfer_file_to_peer_bytes,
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

#[cfg(test)]
mod tests {
    use super::{
        AppError, FILE_CHUNK_BYTES, FILE_NAME_HEADER, MAC_ID_HEADER, percent_decode,
        stream_file_to_peer, transfer_metadata,
    };
    use crate::session::SessionCommand;
    use serde::Deserialize;
    use tokio::sync::mpsc;

    /// Independent mirror of the wire frame so the test validates what the peer
    /// actually receives rather than what the sender thinks it sent.
    #[derive(Debug, Deserialize)]
    struct DecodedChunk {
        transfer_id: u32,
        file_name: String,
        offset: u64,
        total_bytes: u64,
        data: Vec<u8>,
        is_last: bool,
    }

    async fn receive_chunks(rx: &mut mpsc::Receiver<SessionCommand>) -> Vec<DecodedChunk> {
        let mut payloads = Vec::new();
        while let Some(command) = rx.recv().await {
            if let SessionCommand::FileChunk(payload) = command {
                payloads.push(payload);
            }
        }
        payloads
            .iter()
            .filter_map(|payload| serde_json::from_slice::<DecodedChunk>(payload).ok())
            .collect()
    }

    fn sample_bytes(len: usize) -> Vec<u8> {
        (0..len).map(|index| (index % 251) as u8).collect()
    }

    #[test]
    fn percent_decode_round_trips_utf8_file_names() {
        assert_eq!(
            percent_decode("My%20Mac%20%F0%9F%8D%8E"),
            Some("My Mac 🍎".to_string())
        );
        assert_eq!(
            percent_decode("R%C3%A9sum%C3%A9.pdf"),
            Some("Résumé.pdf".to_string())
        );
        // Unescaped characters pass through and `+` stays a literal plus.
        assert_eq!(percent_decode("a+b.bin"), Some("a+b.bin".to_string()));
        // Truncated escapes, non-hex digits and non-UTF-8 output are rejected.
        assert_eq!(percent_decode("bad%2"), None);
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%FF"), None);
        assert_eq!(percent_decode("%F0%9F"), None);
    }

    #[test]
    fn transfer_metadata_decodes_both_headers() {
        let metadata = transfer_metadata(Some("peer%2D1"), Some("R%C3%A9sum%C3%A9.pdf"));
        assert!(
            matches!(&metadata, Ok((mac_id, name)) if mac_id == "peer-1" && name == "Résumé.pdf"),
            "unexpected metadata: {metadata:?}"
        );
    }

    #[test]
    fn transfer_metadata_rejects_missing_empty_or_malformed_headers() {
        assert!(transfer_metadata(None, Some("a.txt")).is_err());
        assert!(transfer_metadata(Some("peer"), None).is_err());
        assert!(transfer_metadata(Some(""), Some("a.txt")).is_err());
        assert!(transfer_metadata(Some("peer"), Some("")).is_err());
        assert!(transfer_metadata(Some("%ZZ"), Some("a.txt")).is_err());

        let missing = transfer_metadata(None, Some("a.txt"));
        assert!(
            matches!(&missing, Err(AppError::Message(message)) if message.contains(MAC_ID_HEADER)),
            "error should name the header: {missing:?}"
        );
        let missing_name = transfer_metadata(Some("peer"), None);
        assert!(
            matches!(&missing_name, Err(AppError::Message(message)) if message.contains(FILE_NAME_HEADER)),
            "error should name the header: {missing_name:?}"
        );
    }

    #[tokio::test]
    async fn stream_file_to_peer_chunks_contiguously_and_reports_final_progress() {
        let data = sample_bytes(FILE_CHUNK_BYTES * 2 + 17);
        let (tx, mut rx) = mpsc::channel(8);
        let mut progress = Vec::new();
        let result = stream_file_to_peer(&tx, "clip.mov", &data, |pct, completed| {
            progress.push((pct, completed));
        })
        .await;
        drop(tx);
        assert!(result.is_ok(), "{result:?}");

        let chunks = receive_chunks(&mut rx).await;
        assert_eq!(chunks.len(), 3, "expected three 64 KiB frames");
        assert_eq!(progress.len(), chunks.len());

        let mut reassembled = Vec::new();
        let mut expected_offset = 0u64;
        for chunk in &chunks {
            assert_eq!(chunk.offset, expected_offset);
            assert_eq!(chunk.total_bytes, data.len() as u64);
            assert_eq!(chunk.file_name, "clip.mov");
            assert!(
                chunk.data.len() <= FILE_CHUNK_BYTES,
                "chunk exceeds the wire chunk size: {}",
                chunk.data.len()
            );
            expected_offset += chunk.data.len() as u64;
            reassembled.extend_from_slice(&chunk.data);
        }
        assert_eq!(reassembled, data);
        assert_eq!(chunks.iter().filter(|chunk| chunk.is_last).count(), 1);
        assert!(chunks.last().is_some_and(|chunk| chunk.is_last));
        assert!(
            chunks
                .windows(2)
                .all(|pair| pair[0].transfer_id == pair[1].transfer_id)
        );
        assert_eq!(progress.last().copied(), Some((100, true)));
    }

    #[tokio::test]
    async fn stream_file_to_peer_sends_one_terminal_chunk_for_empty_files() {
        let (tx, mut rx) = mpsc::channel(4);
        let mut progress = Vec::new();
        let result = stream_file_to_peer(&tx, "empty.txt", &[], |pct, completed| {
            progress.push((pct, completed));
        })
        .await;
        drop(tx);
        assert!(result.is_ok(), "{result:?}");

        let chunks = receive_chunks(&mut rx).await;
        assert_eq!(chunks.len(), 1);
        assert!(
            matches!(&chunks[0], chunk if chunk.data.is_empty() && chunk.is_last && chunk.total_bytes == 0 && chunk.offset == 0),
            "unexpected terminal chunk: {chunks:?}"
        );
        assert_eq!(progress, vec![(100, true)]);
    }

    #[tokio::test]
    async fn stream_file_to_peer_reports_closed_channel() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let result = stream_file_to_peer(&tx, "a.bin", &[1, 2, 3], |_, _| {}).await;
        assert!(
            matches!(&result, Err(AppError::Message(message)) if message.contains("closed")),
            "unexpected result: {result:?}"
        );
    }
}
