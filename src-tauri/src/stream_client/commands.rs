use super::ActiveStreamHost;
use super::CLIPBOARD_LIMIT;
use super::CONTROL_AUDIO;
use super::CONTROL_CAPABILITIES;
use super::CONTROL_CLIPBOARD_READ;
use super::Connection;
use super::DEFAULT_STREAM;
use super::HELLO_FLAG_MATCH_REFRESH;
use super::STREAM_WRITE_TIMEOUT;
use super::StreamManager;
use super::TYPE_CLIPBOARD;
use super::audio::AudioHandle;
use super::audio::AudioNegotiation;
use super::metrics::MetricsHandle;
use super::metrics::StreamInfo;
use super::metrics::StreamMetricsSnapshot;
use super::metrics::StreamMetricsState;
use super::readers::spawn_clock;
use super::readers::spawn_tcp_reader;
use super::readers::spawn_udp_reader;
use super::session::OpenedSession;
use super::session::PairingAttempt;
use super::session::StreamRequest;
use super::session::enqueue;
use super::session::open_with_fallback;
use super::stream_key;
use super::wire::control_packet;
use super::wire::gamepad_packet;
use super::wire::key_packet;
use super::wire::mouse_packet;
use super::wire::packet;
use orchardpane_mac_input_bridge::MacInputBridge;
use orchardpane_pairing::PairingKey;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use tauri::AppHandle;
use tauri::ipc::Channel;
use tauri::ipc::InvokeResponseBody;
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn connect_orchard_stream(
    app: AppHandle,
    state: tauri::State<'_, StreamManager>,
    host: String,
    port: u16,
    width: Option<u16>,
    height: Option<u16>,
    fps: Option<u16>,
    bitrate_kbps: Option<u32>,
    codec: Option<u8>,
    codec_mask: Option<u8>,
    quality: Option<u8>,
    match_refresh: Option<bool>,
    transport: Option<String>,
    pairing_key: Option<String>,
    allow_legacy_pairing: Option<bool>,
    stream_id: Option<String>,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<StreamInfo, String> {
    let stream_id = stream_key(stream_id);
    let native = stream_id == DEFAULT_STREAM;
    let address = format!("{host}:{port}");
    let pairing_text = if let Some(code) = pairing_key
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty())
    {
        Some(code.to_string())
    } else {
        let saved_address = address.clone();
        tauri::async_runtime::spawn_blocking(move || {
            crate::storage::load_pairing_code(&saved_address)
        })
        .await
        .map_err(|error| format!("saved pairing task: {error}"))?
        .map_err(|error| error.to_string())?
    };
    let pairing_key = pairing_text
        .as_deref()
        .map(PairingKey::parse)
        .transpose()
        .map_err(|error| format!("pairing code: {error}"))?;
    let client_id = tauri::async_runtime::spawn_blocking(crate::storage::load_or_create_client_id)
        .await
        .map_err(|error| format!("client id task: {error}"))?
        .map_err(|error| error.to_string())?;
    let pairing = pairing_key.as_ref().map(|key| PairingAttempt {
        key,
        pin: if key.is_pin() {
            pairing_text.as_deref()
        } else {
            None
        },
        allow_legacy: allow_legacy_pairing.unwrap_or(false),
    });
    crate::app_log::append(&format!(
        "connect request address={address} codec={codec:?} transport={transport:?} paired={} fps={fps:?} bitrate={bitrate_kbps:?}",
        pairing_key.is_some()
    ));
    let request = StreamRequest {
        width: width.unwrap_or(1920),
        height: height.unwrap_or(1080),
        fps: fps.unwrap_or(60),
        bitrate_kbps: bitrate_kbps.unwrap_or(20_000),
        codec: codec.unwrap_or(1),
        codec_mask,
        quality_percent: quality.unwrap_or(72).min(95),
        flags: if match_refresh.unwrap_or(false) {
            HELLO_FLAG_MATCH_REFRESH
        } else {
            0
        },
        // Paired UDP is authenticated with a key derived from the pairing token.
        udp: matches!(transport.as_deref(), Some("udp" | "auto")),
    };
    let OpenedSession {
        info,
        read_half,
        mut write_half,
        udp,
    } = open_with_fallback(&address, &request, pairing.as_ref(), &client_id)
        .await
        .map_err(|error| {
            crate::app_log::append(&format!("connect failed: {error}"));
            error
        })?;

    tracing::info!(
        %address,
        width = info.width,
        height = info.height,
        fps = info.fps,
        codec = %info.codec,
        transport = %info.transport,
        "OrchardStream host connected"
    );
    if native {
        crate::native_video::set_stream_codec(&info.codec);
        crate::native_video::reset_stream();
    }
    crate::app_log::append(&format!(
        "connected {}x{}@{} codec={} transport={}",
        info.width, info.height, info.fps, info.codec, info.transport
    ));

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    let cancel = CancellationToken::new();
    let mut tasks: Vec<JoinHandle<()>> = Vec::new();
    tasks.push(tokio::spawn({
        let cancel = cancel.clone();
        async move {
            loop {
                let packet = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    packet = rx.recv() => match packet {
                        Some(packet) => packet,
                        None => break,
                    },
                };
                let write =
                    tokio::time::timeout(STREAM_WRITE_TIMEOUT, write_half.write_all(&packet));
                let result = tokio::select! {
                    biased;
                    () = cancel.cancelled() => break,
                    result = write => result,
                };
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::debug!(%error, "stream writer stopped");
                        break;
                    }
                    Err(_elapsed) => {
                        tracing::warn!(
                            timeout_ms = STREAM_WRITE_TIMEOUT.as_millis(),
                            "stream write stalled; dropping connection"
                        );
                        break;
                    }
                }
            }
        }
    }));

    let metrics: MetricsHandle = Arc::new(StdMutex::new(StreamMetricsState::default()));
    let audio: AudioHandle = Arc::new(StdMutex::new(AudioNegotiation::default()));
    if let Some(udp) = udp {
        // Even when video bypasses TCP via OPV2, the TCP reader must stay
        // alive for audio, clipboard, notices, and capability updates.
        tasks.push(spawn_tcp_reader(
            app.clone(),
            read_half,
            Some(on_frame.clone()),
            Arc::clone(&metrics),
            Arc::clone(&audio),
            tx.clone(),
            false,
            stream_id.clone(),
            cancel.clone(),
        ));
        tasks.push(spawn_udp_reader(
            app,
            udp,
            tx.clone(),
            on_frame,
            Arc::clone(&metrics),
            stream_id.clone(),
            cancel.clone(),
        ));
    } else {
        tasks.push(spawn_tcp_reader(
            app,
            read_half,
            Some(on_frame),
            Arc::clone(&metrics),
            Arc::clone(&audio),
            tx.clone(),
            true,
            stream_id.clone(),
            cancel.clone(),
        ));
    }
    tasks.push(spawn_clock(tx.clone(), cancel.clone()));
    // The macOS host sends capabilities (and its audio codecs) only on
    // request; the Windows host also sends them unprompted.
    if let Err(error) = tx.try_send(control_packet(CONTROL_CAPABILITIES, 0)) {
        tracing::warn!(%error, "could not request host capabilities");
    }

    let replaced = state.inner.lock().await.insert(
        stream_id,
        Connection {
            tx,
            audio,
            metrics,
            cancel,
            tasks,
        },
    );
    if let Some(previous) = replaced {
        previous.shutdown().await;
    }

    Ok(info)
}

#[tauri::command]
pub(crate) async fn disconnect_orchard_stream(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id);
    let native = key == DEFAULT_STREAM;
    let connection = state.inner.lock().await.remove(&key);
    if let Some(connection) = connection {
        connection.shutdown().await;
    }
    if native {
        crate::native_video::reset_stream();
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_orchard_audio(
    state: tauri::State<'_, StreamManager>,
    enabled: bool,
    opus: Option<bool>,
    stream_id: Option<String>,
) -> Result<(), String> {
    let key = stream_key(stream_id.clone());
    let pending = {
        let guard = state.inner.lock().await;
        let Some(connection) = guard.get(&key) else {
            return Ok(());
        };
        let mut audio = connection
            .audio
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        audio.enabled = enabled;
        audio.client_opus = opus.unwrap_or(false);
        audio.pending()
    };
    if let Some(value) = pending {
        tracing::info!(value, "host audio control");
        enqueue(&state, stream_id, control_packet(CONTROL_AUDIO, value)).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn request_orchard_clipboard(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(CONTROL_CLIPBOARD_READ, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_clipboard(
    state: tauri::State<'_, StreamManager>,
    text: Option<String>,
    stream_id: Option<String>,
) -> Result<usize, String> {
    let text = match text {
        Some(text) => text,
        None => {
            // Reading the system clipboard can block while another process
            // holds it (Windows clipboard chain), so it must not run on an
            // async worker thread.
            tokio::task::spawn_blocking(local_clipboard_text)
                .await
                .map_err(|error| format!("clipboard task failed: {error}"))??
        }
    };
    if text.len() > CLIPBOARD_LIMIT {
        return Err(format!(
            "clipboard is {} bytes; the host accepts at most {CLIPBOARD_LIMIT}",
            text.len()
        ));
    }
    enqueue(
        &state,
        stream_id,
        packet(TYPE_CLIPBOARD, 0, text.as_bytes()),
    )
    .await;
    Ok(text.len())
}

#[tauri::command]
pub(crate) fn write_local_clipboard(text: String) -> Result<(), String> {
    arboard::Clipboard::new()
        .map_err(|error| format!("open clipboard: {error}"))?
        .set_text(text)
        .map_err(|error| format!("write clipboard: {error}"))
}

fn local_clipboard_text() -> Result<String, String> {
    arboard::Clipboard::new()
        .map_err(|error| format!("open clipboard: {error}"))?
        .get_text()
        .map_err(|error| format!("read clipboard: {error}"))
}

#[tauri::command]
pub(crate) async fn start_orchard_windows_host(
    state: tauri::State<'_, StreamManager>,
    port: Option<u16>,
    fps: Option<u32>,
    bitrate_kbps: Option<u32>,
    max_viewers: Option<u8>,
    require_consent: Option<bool>,
    view_only: Option<bool>,
) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (
            state,
            port,
            fps,
            bitrate_kbps,
            max_viewers,
            require_consent,
            view_only,
        );
        Err("In-process hardware stream host is currently available on Windows".to_string())
    }

    #[cfg(target_os = "windows")]
    {
        let mut guard = state
            .windows_host
            .lock()
            .map_err(|_| "stream host state poisoned".to_string())?;
        if let Some(previous) = guard.take() {
            if let Err(error) = previous.shutdown_tx.send(true) {
                tracing::debug!(%error, "previous windows host already stopped");
            }
            previous.task.abort();
        }

        let bound_port = port.unwrap_or(5901);
        let args = orchardpane_windows_host::HostArgs {
            bind: "0.0.0.0".to_string(),
            port: bound_port,
            fps: fps.unwrap_or(120),
            bitrate_kbps: bitrate_kbps.unwrap_or(80_000),
            monitor: 1,
            log_input: false,
            pairing_key_file: None,
            pairing_pin: None,
            allow_legacy_pairing: true,
            pin_tracker: None,
            pin_updates: None,
            opus: true,
            audio_bitrate_kbps: 192,
            audio_redundancy: 0,
            encode_quality: false,
            max_viewers: max_viewers.unwrap_or(4) as usize,
            require_consent: require_consent.unwrap_or(false),
            view_only: view_only.unwrap_or(false),
            latency_sample: 60,
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let task = tokio::spawn(async move {
            tracing::info!(bound_port, "OrchardStream in-process Windows host starting");
            if let Err(error) = orchardpane_windows_host::run_with_shutdown(args, shutdown_rx).await
            {
                tracing::error!(%error, "Windows host task ended with error");
            }
        });

        *guard = Some(ActiveStreamHost { shutdown_tx, task });
        tracing::info!(bound_port, "OrchardStream Windows host started in-process");
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn orchard_windows_host_running(
    state: tauri::State<'_, StreamManager>,
) -> Result<bool, String> {
    let guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    Ok(guard.as_ref().is_some_and(|h| !h.task.is_finished()))
}

#[tauri::command]
pub(crate) async fn stop_orchard_windows_host(
    state: tauri::State<'_, StreamManager>,
) -> Result<(), String> {
    let mut guard = state
        .windows_host
        .lock()
        .map_err(|_| "Windows host state poisoned".to_string())?;
    if let Some(host) = guard.take() {
        if let Err(error) = host.shutdown_tx.send(true) {
            tracing::debug!(%error, "windows host already stopped");
        }
        host.task.abort();
        tracing::info!("Windows NVENC host stopped");
    }
    Ok(())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "the API deliberately takes ownership"
)]
#[tauri::command]
pub(crate) fn save_debug_frame(width: u32, height: u32, rgba: Vec<u8>) -> Result<String, String> {
    if width == 0 || height == 0 || width > 2048 || height > 2048 {
        return Err("invalid debug frame size".to_string());
    }
    let expected = usize::try_from(width)
        .ok()
        .and_then(|w| usize::try_from(height).ok().map(|h| w * h * 4))
        .ok_or_else(|| "debug frame size overflow".to_string())?;
    if rgba.len() != expected {
        return Err(format!(
            "debug frame has {} bytes, expected {expected}",
            rgba.len()
        ));
    }
    let row_stride =
        (usize::try_from(width).map_err(|_| "width overflow".to_string())? * 3 + 3) & !3;
    let image_size = row_stride
        .checked_mul(usize::try_from(height).map_err(|_| "height overflow".to_string())?)
        .ok_or_else(|| "debug frame image size overflow".to_string())?;
    let file_size = 54usize
        .checked_add(image_size)
        .ok_or_else(|| "debug frame file size overflow".to_string())?;
    let mut bmp = Vec::with_capacity(file_size);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&u32::try_from(file_size).unwrap_or(u32::MAX).to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&0u16.to_le_bytes());
    bmp.extend_from_slice(&54u32.to_le_bytes());
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&i32::try_from(width).unwrap_or(i32::MAX).to_le_bytes());
    bmp.extend_from_slice(&i32::try_from(height).unwrap_or(i32::MAX).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&u32::try_from(image_size).unwrap_or(u32::MAX).to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&2835i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    let width_usize = usize::try_from(width).map_err(|_| "width overflow".to_string())?;
    let height_usize = usize::try_from(height).map_err(|_| "height overflow".to_string())?;
    for y in (0..height_usize).rev() {
        for x in 0..width_usize {
            let index = (y * width_usize + x) * 4;
            bmp.push(rgba[index + 2]);
            bmp.push(rgba[index + 1]);
            bmp.push(rgba[index]);
        }
        while bmp.len() % 4 != 0 {
            bmp.push(0);
        }
    }
    #[cfg(target_os = "macos")]
    let path = std::path::PathBuf::from("/tmp/orchard-mac-frame.bmp");
    #[cfg(not(target_os = "macos"))]
    let path = std::env::temp_dir().join("orchard-mac-frame.bmp");
    std::fs::write(&path, &bmp).map_err(|error| format!("write {}: {error}", path.display()))?;
    Ok(path.display().to_string())
}

#[tauri::command]
pub(crate) async fn get_orchard_stream_metrics(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<StreamMetricsSnapshot, String> {
    let key = stream_key(stream_id);
    let guard = state.inner.lock().await;
    let Some(connection) = guard.get(&key) else {
        return Ok(StreamMetricsSnapshot::default());
    };
    let snapshot = connection
        .metrics
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .snapshot();
    Ok(snapshot)
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn send_orchard_pointer(
    state: tauri::State<'_, StreamManager>,
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(
        &state,
        stream_id,
        mouse_packet(x, y, buttons, action, scroll_x, scroll_y),
    )
    .await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_key(
    state: tauri::State<'_, StreamManager>,
    app_state: tauri::State<'_, crate::AppState>,
    dom_code: String,
    key_char: Option<String>,
    down: bool,
    stream_id: Option<String>,
) -> Result<(), String> {
    // Honour the same Ctrl/Cmd swap setting the RFB viewport uses, so the
    // toggle stays meaningful inside the OrchardStream overlay.
    let config = app_state.input_bridge.lock().await.config.clone();
    let bridge = MacInputBridge::new(config);
    let keysym =
        bridge.translate_windows_key(&dom_code, key_char.and_then(|value| value.chars().next()));
    if let Some(keysym) = keysym {
        enqueue(&state, stream_id, key_packet(down, keysym)).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn send_orchard_keysym(
    state: tauri::State<'_, StreamManager>,
    down: bool,
    keysym: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, key_packet(down, keysym)).await;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the function mirrors a fixed wire or FFI signature"
)]
#[tauri::command]
pub(crate) async fn send_orchard_gamepad(
    state: tauri::State<'_, StreamManager>,
    id: u8,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(
        &state,
        stream_id,
        gamepad_packet(
            id,
            buttons,
            left_trigger,
            right_trigger,
            left_stick_x,
            left_stick_y,
            right_stick_x,
            right_stick_y,
        ),
    )
    .await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn request_orchard_keyframe(
    state: tauri::State<'_, StreamManager>,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(1, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_orchard_bitrate(
    state: tauri::State<'_, StreamManager>,
    bitrate_kbps: u32,
    stream_id: Option<String>,
) -> Result<(), String> {
    enqueue(&state, stream_id, control_packet(2, bitrate_kbps)).await;
    Ok(())
}
