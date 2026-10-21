//! Client for the OrchardStream Video v1 protocol spoken by the macOS host
//! (`macos-host/`). Frames are H.264 or HEVC Annex-B access units and are
//! forwarded to the webview as a packed binary message that `StreamView.tsx`
//! feeds straight into WebCodecs.
//!
//! Wire format: see `macos-host/PROTOCOL.md`.

use std::time::Duration;

use orchardpane_mac_input_bridge::MacInputBridge;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinHandle;

const MAGIC: &[u8; 4] = b"OPV1";
const HEADER_SIZE: usize = 16;

const TYPE_HELLO: u8 = 1;
const TYPE_ACK: u8 = 2;
const TYPE_VIDEO: u8 = 3;
const TYPE_MOUSE: u8 = 4;
const TYPE_KEY: u8 = 5;
const TYPE_CONTROL: u8 = 6;

/// Video message handed to the webview:
/// `[kind u8 = 1][flags u8][reserved u16][pts_us u64][annex-b bytes]`.
const VIDEO_MESSAGE_KIND: u8 = 1;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamInfo {
    pub width: u16,
    pub height: u16,
    pub fps: u16,
    pub display_id: u32,
    pub point_width: f32,
    pub point_height: f32,
    pub codec: String,
}

struct Connection {
    tx: mpsc::Sender<Vec<u8>>,
    reader: JoinHandle<()>,
}

#[derive(Default)]
pub(crate) struct StreamManager {
    inner: Mutex<Option<Connection>>,
}

fn packet(kind: u8, flags: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes()); // seq, unused by the host
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn hello_packet(
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    codec: u8,
    quality_percent: u8,
    flags: u8,
) -> Vec<u8> {
    let mut payload = Vec::with_capacity(15);
    payload.extend_from_slice(&1u16.to_be_bytes()); // protocol version
    payload.push(codec); // 1 = H.264 Annex-B, 2 = HEVC Annex-B
    payload.push(flags); // bit 0 asks the host to match the display refresh
    payload.extend_from_slice(&width.to_be_bytes());
    payload.extend_from_slice(&height.to_be_bytes());
    payload.extend_from_slice(&fps.to_be_bytes());
    payload.extend_from_slice(&bitrate_kbps.to_be_bytes());
    // Optional v1 trailing byte: 0 = host default, otherwise 50...95.
    payload.push(quality_percent.min(95));
    packet(TYPE_HELLO, 0, &payload)
}

fn codec_name(id: u8) -> &'static str {
    match id {
        2 => "hevc",
        _ => "h264",
    }
}

fn parse_ack(payload: &[u8]) -> Result<StreamInfo, String> {
    if payload.len() < 20 {
        return Err(format!("short hello ack ({} bytes)", payload.len()));
    }
    let status = payload[0];
    if status != 0 {
        let reason = match status {
            1 => "the host is already streaming to another client",
            2 => "the host could not start the requested codec",
            _ => "the host rejected the request",
        };
        return Err(reason.to_string());
    }
    let width = u16::from_be_bytes([payload[2], payload[3]]);
    let height = u16::from_be_bytes([payload[4], payload[5]]);
    let fps = u16::from_be_bytes([payload[6], payload[7]]);
    let display_id = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
    let point_width = f32::from_be_bytes([payload[12], payload[13], payload[14], payload[15]]);
    let point_height = f32::from_be_bytes([payload[16], payload[17], payload[18], payload[19]]);

    Ok(StreamInfo {
        width,
        height,
        fps,
        display_id,
        point_width,
        point_height,
        codec: codec_name(payload[1]).to_string(),
    })
}

async fn read_packet<R: AsyncRead + Unpin>(reader: &mut R) -> Result<(u8, Vec<u8>), String> {
    let mut header = [0u8; HEADER_SIZE];
    reader
        .read_exact(&mut header)
        .await
        .map_err(|e| format!("read header: {e}"))?;
    if &header[0..4] != MAGIC {
        return Err("host sent an invalid magic value".to_string());
    }
    let length = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;
    if length > 16 * 1024 * 1024 {
        return Err(format!("host packet too large ({length} bytes)"));
    }
    let mut payload = vec![0u8; length];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("read payload: {e}"))?;
    Ok((header[4], payload))
}

fn mouse_packet(x: u16, y: u16, buttons: u8, action: u8, scroll_x: i16, scroll_y: i16) -> Vec<u8> {
    let mut payload = Vec::with_capacity(12);
    payload.extend_from_slice(&x.to_be_bytes());
    payload.extend_from_slice(&y.to_be_bytes());
    payload.push(buttons);
    payload.push(action);
    payload.extend_from_slice(&0u16.to_be_bytes());
    payload.extend_from_slice(&scroll_x.to_be_bytes());
    payload.extend_from_slice(&scroll_y.to_be_bytes());
    packet(TYPE_MOUSE, 0, &payload)
}

fn key_packet(down: bool, keysym: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(6);
    payload.push(u8::from(down));
    payload.push(0);
    payload.extend_from_slice(&keysym.to_be_bytes());
    packet(TYPE_KEY, 0, &payload)
}

fn control_packet(command: u8, value: u32) -> Vec<u8> {
    let mut payload = Vec::with_capacity(5);
    payload.push(command);
    payload.extend_from_slice(&value.to_be_bytes());
    packet(TYPE_CONTROL, 0, &payload)
}

async fn enqueue(manager: &StreamManager, packet: Vec<u8>) {
    let guard = manager.inner.lock().await;
    if let Some(connection) = guard.as_ref() {
        // Input must never block the UI thread; a short bound keeps a wedged
        // socket from freezing pointer movement.
        let _ = tokio::time::timeout(Duration::from_millis(500), connection.tx.send(packet)).await;
    }
}

struct OpenedSession {
    info: StreamInfo,
    read_half: OwnedReadHalf,
    write_half: OwnedWriteHalf,
}

#[derive(Clone, Copy)]
struct StreamRequest {
    width: u16,
    height: u16,
    fps: u16,
    bitrate_kbps: u32,
    codec: u8,
    quality_percent: u8,
    flags: u8,
}

enum OpenFailure {
    /// The host answered `.unsupported`, so another codec may work.
    Unsupported,
    Message(String),
}

async fn open_session(
    address: &str,
    request: &StreamRequest,
) -> Result<OpenedSession, OpenFailure> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(address))
        .await
        .map_err(|_| OpenFailure::Message(format!("connect to {address}: timed out")))?
        .map_err(|e| OpenFailure::Message(format!("connect to {address}: {e}")))?;
    stream
        .set_nodelay(true)
        .map_err(|e| OpenFailure::Message(format!("set TCP_NODELAY: {e}")))?;

    let (mut read_half, mut write_half) = stream.into_split();
    write_half
        .write_all(&hello_packet(
            request.width,
            request.height,
            request.fps,
            request.bitrate_kbps,
            request.codec,
            request.quality_percent,
            request.flags,
        ))
        .await
        .map_err(|e| OpenFailure::Message(format!("send hello: {e}")))?;

    // The host may still be starting ScreenCaptureKit (or waiting for the user
    // to answer the Screen Recording prompt), so give the handshake room.
    let (kind, payload) =
        tokio::time::timeout(Duration::from_secs(30), read_packet(&mut read_half))
            .await
            .map_err(|_| OpenFailure::Message(format!("{address} did not answer the handshake")))?
            .map_err(OpenFailure::Message)?;
    if kind != TYPE_ACK {
        return Err(OpenFailure::Message(format!(
            "expected hello ack, got packet type {kind}"
        )));
    }
    if payload.first() == Some(&2) {
        return Err(OpenFailure::Unsupported);
    }
    let info = parse_ack(&payload).map_err(OpenFailure::Message)?;
    Ok(OpenedSession {
        info,
        read_half,
        write_half,
    })
}

/// Opens a session, retrying once with H.264 when an HEVC-capable client asks
/// for HEVC but the Mac's encoder cannot provide it (or the operator pinned
/// the host to H.264).
async fn open_with_fallback(
    address: &str,
    request: &StreamRequest,
) -> Result<OpenedSession, String> {
    match open_session(address, request).await {
        Ok(session) => Ok(session),
        Err(OpenFailure::Unsupported) if request.codec == 2 => {
            tracing::info!(%address, "host rejected HEVC; retrying with H.264");
            let fallback = StreamRequest {
                codec: 1,
                ..*request
            };
            open_session(address, &fallback)
                .await
                .map_err(|failure| match failure {
                    OpenFailure::Unsupported => {
                        "the host does not support H.264 either".to_string()
                    }
                    OpenFailure::Message(message) => message,
                })
        }
        Err(OpenFailure::Unsupported) => Err("the host rejected the stream request".to_string()),
        Err(OpenFailure::Message(message)) => Err(message),
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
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
    quality: Option<u8>,
    match_refresh: Option<bool>,
    on_frame: Channel<InvokeResponseBody>,
) -> Result<StreamInfo, String> {
    let address = format!("{host}:{port}");
    let request = StreamRequest {
        width: width.unwrap_or(1920),
        height: height.unwrap_or(1080),
        fps: fps.unwrap_or(60),
        bitrate_kbps: bitrate_kbps.unwrap_or(20_000),
        codec: codec.unwrap_or(1),
        quality_percent: quality.unwrap_or(72).min(95),
        flags: u8::from(match_refresh.unwrap_or(false)),
    };
    let OpenedSession {
        info,
        mut read_half,
        mut write_half,
    } = open_with_fallback(&address, &request).await?;

    tracing::info!(
        %address,
        width = info.width,
        height = info.height,
        fps = info.fps,
        codec = %info.codec,
        "OrchardStream host connected"
    );

    let (tx, mut rx) = mpsc::channel::<Vec<u8>>(64);
    tokio::spawn(async move {
        while let Some(packet) = rx.recv().await {
            if write_half.write_all(&packet).await.is_err() {
                break;
            }
        }
    });

    let reader = tokio::spawn(async move {
        loop {
            let packet = read_packet(&mut read_half).await;
            let Ok((kind, payload)) = packet else {
                break;
            };
            if kind != TYPE_VIDEO || payload.len() < 12 {
                continue;
            }
            let pts = u64::from_be_bytes([
                payload[0], payload[1], payload[2], payload[3], payload[4], payload[5], payload[6],
                payload[7],
            ]);
            let flags = payload[8];

            let mut message = Vec::with_capacity(12 + payload.len() - 12);
            message.push(VIDEO_MESSAGE_KIND);
            message.push(flags);
            message.extend_from_slice(&[0, 0]);
            message.extend_from_slice(&pts.to_be_bytes());
            message.extend_from_slice(&payload[12..]);

            let _ = on_frame.send(InvokeResponseBody::Raw(message));
        }
        let _ = app.emit("orchard-stream-closed", ());
    });

    if let Some(previous) = state.inner.lock().await.replace(Connection { tx, reader }) {
        previous.reader.abort();
    }

    Ok(info)
}

#[tauri::command]
pub(crate) async fn disconnect_orchard_stream(
    state: tauri::State<'_, StreamManager>,
) -> Result<(), String> {
    if let Some(connection) = state.inner.lock().await.take() {
        connection.reader.abort();
    }
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_orchard_pointer(
    state: tauri::State<'_, StreamManager>,
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
) -> Result<(), String> {
    enqueue(
        &state,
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
) -> Result<(), String> {
    // Honour the same Ctrl/Cmd swap setting the RFB viewport uses, so the
    // toggle stays meaningful inside the OrchardStream overlay.
    let config = app_state.input_bridge.lock().await.config.clone();
    let bridge = MacInputBridge::new(config);
    let keysym =
        bridge.translate_windows_key(&dom_code, key_char.and_then(|value| value.chars().next()));
    if let Some(keysym) = keysym {
        enqueue(&state, key_packet(down, keysym)).await;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn request_orchard_keyframe(
    state: tauri::State<'_, StreamManager>,
) -> Result<(), String> {
    enqueue(&state, control_packet(1, 0)).await;
    Ok(())
}

#[tauri::command]
pub(crate) async fn set_orchard_bitrate(
    state: tauri::State<'_, StreamManager>,
    bitrate_kbps: u32,
) -> Result<(), String> {
    enqueue(&state, control_packet(2, bitrate_kbps)).await;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn hello_matches_the_wire_format() {
        let packet = hello_packet(1920, 1080, 60, 20_000, 2, 72, 1);
        assert_eq!(&packet[0..4], MAGIC);
        assert_eq!(packet[4], TYPE_HELLO);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            15
        );
        assert_eq!(u16::from_be_bytes([packet[16], packet[17]]), 1);
        assert_eq!(packet[18], 2);
        assert_eq!(packet[19], 1);
        assert_eq!(u16::from_be_bytes([packet[20], packet[21]]), 1920);
        assert_eq!(u16::from_be_bytes([packet[22], packet[23]]), 1080);
        assert_eq!(u16::from_be_bytes([packet[24], packet[25]]), 60);
        assert_eq!(
            u32::from_be_bytes([packet[26], packet[27], packet[28], packet[29]]),
            20_000
        );
        assert_eq!(packet.len(), 31);
        assert_eq!(packet[30], 72);
    }

    #[test]
    fn ack_parses_the_host_reply() {
        let mut payload = Vec::new();
        payload.push(0); // ok
        payload.push(2); // hevc
        payload.extend_from_slice(&1920u16.to_be_bytes());
        payload.extend_from_slice(&1080u16.to_be_bytes());
        payload.extend_from_slice(&60u16.to_be_bytes());
        payload.extend_from_slice(&7u32.to_be_bytes());
        payload.extend_from_slice(&1920.0f32.to_be_bytes());
        payload.extend_from_slice(&1080.0f32.to_be_bytes());

        let info = parse_ack(&payload).expect("ack should parse");
        assert_eq!(info.width, 1920);
        assert_eq!(info.height, 1080);
        assert_eq!(info.fps, 60);
        assert_eq!(info.display_id, 7);
        assert_eq!(info.point_width, 1920.0);
        assert_eq!(info.point_height, 1080.0);
        assert_eq!(info.codec, "hevc");
    }

    #[test]
    fn ack_reports_busy_and_short_payloads() {
        let mut busy = vec![1u8; 20];
        busy[0] = 1;
        assert!(parse_ack(&busy).is_err());
        assert!(parse_ack(&[0u8; 19]).is_err());
    }

    #[test]
    fn mouse_packet_is_twelve_bytes() {
        let packet = mouse_packet(640, 480, 1, 1, 0, 0);
        assert_eq!(packet[4], TYPE_MOUSE);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            12
        );
        assert_eq!(u16::from_be_bytes([packet[16], packet[17]]), 640);
        assert_eq!(u16::from_be_bytes([packet[18], packet[19]]), 480);
        assert_eq!(packet[20], 1);
        assert_eq!(packet[21], 1);
    }

    #[test]
    fn key_packet_is_six_bytes() {
        let packet = key_packet(true, 0xFFE1);
        assert_eq!(packet[4], TYPE_KEY);
        assert_eq!(
            u32::from_be_bytes([packet[12], packet[13], packet[14], packet[15]]),
            6
        );
        assert_eq!(packet[16], 1);
        assert_eq!(
            u32::from_be_bytes([packet[18], packet[19], packet[20], packet[21]]),
            0xFFE1
        );
    }
}
