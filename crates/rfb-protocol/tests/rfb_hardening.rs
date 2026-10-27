//! Adversarial end-to-end tests for the RFB host session loop.
//!
//! These drive the public `start_rfb_server` API over a real TCP socket so the
//! tests exercise the same framing path as a remote client. Each test asserts
//! both the absence of an injected event and that the host closed the session.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test code may use unwrap"
)]

use std::time::Duration;

use orchardpane_rfb_protocol::limits::{
    MAX_CUT_TEXT_LEN, MAX_FILE_CHUNK_LEN, MAX_WIRE_CONTROL_LEN,
};
use orchardpane_rfb_protocol::{
    GuestEvent, HostAuthMode, HostConfig, HostServerHandle, OrchardWireControl, SharedServerFrame,
    start_rfb_server_shared, start_rfb_server_with_timeouts,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{broadcast, mpsc};

const EVENT_WINDOW: Duration = Duration::from_secs(2);

struct TestServer {
    handle: std::sync::Arc<HostServerHandle>,
    events: mpsc::Receiver<GuestEvent>,
}

impl TestServer {
    async fn start(view_only: bool) -> Self {
        Self::start_with_timeouts(
            view_only,
            Duration::from_secs(10),
            Some(Duration::from_secs(60)),
        )
        .await
    }

    async fn start_with_timeouts(
        view_only: bool,
        handshake_timeout: Duration,
        idle_timeout: Option<Duration>,
    ) -> Self {
        let (frame_tx, _frame_rx) = broadcast::channel(4);
        let (event_tx, events) = mpsc::channel(32);
        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: HostAuthMode::None,
            name: "RFB-Hardening-Test".to_string(),
            width: 64,
            height: 48,
            default_view_only: view_only,
        };
        let handle = start_rfb_server_with_timeouts(
            config,
            frame_tx,
            event_tx,
            handshake_timeout,
            idle_timeout,
        )
        .await
        .expect("server start failed");
        Self { handle, events }
    }

    async fn connect(&self) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", self.handle.bound_port))
            .await
            .expect("client connect failed");
        let mut banner = [0u8; 12];
        stream.read_exact(&mut banner).await.unwrap();
        assert_eq!(&banner, b"RFB 003.008\n");
        stream.write_all(b"RFB 003.008\n").await.unwrap();

        assert_eq!(stream.read_u8().await.unwrap(), 1, "security type count");
        assert_eq!(stream.read_u8().await.unwrap(), 1, "security type None");
        stream.write_u8(1).await.unwrap();
        stream.flush().await.unwrap();

        let mut sec_result = [0u8; 4];
        stream.read_exact(&mut sec_result).await.unwrap();
        assert_eq!(sec_result, [0, 0, 0, 0]);

        stream.write_u8(1).await.unwrap(); // ClientInit: shared
        stream.flush().await.unwrap();

        let _width = stream.read_u16().await.unwrap();
        let _height = stream.read_u16().await.unwrap();
        let mut pixel_format = [0u8; 16];
        stream.read_exact(&mut pixel_format).await.unwrap();
        let name_len = stream.read_u32().await.unwrap() as usize;
        let mut name = vec![0u8; name_len];
        stream.read_exact(&mut name).await.unwrap();
        stream
    }

    /// Waits for the connect event so later assertions only see input events.
    async fn drain_connected(&mut self) {
        let event = tokio::time::timeout(EVENT_WINDOW, self.events.recv())
            .await
            .expect("no ClientConnected event")
            .expect("event channel closed");
        assert!(
            matches!(event, GuestEvent::ClientConnected { .. }),
            "{event:?}"
        );
    }
}

/// Waits out the event window and panics if the peer managed to change host
/// state. Disconnect events are expected and ignored.
async fn assert_no_control_events(events: &mut mpsc::Receiver<GuestEvent>) {
    let deadline = tokio::time::Instant::now() + EVENT_WINDOW;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return;
        }
        match tokio::time::timeout(remaining, events.recv()).await {
            Err(_) | Ok(None) => return,
            Ok(Some(
                GuestEvent::ClientConnected { .. } | GuestEvent::ClientDisconnected { .. },
            )) => {}
            Ok(Some(event)) => panic!("unexpected host-state event: {event:?}"),
        }
    }
}

async fn spawn_payload(mut writer: OwnedWriteHalf, bytes: Vec<u8>) {
    let _ = writer.write_all(&bytes).await;
    let _ = writer.flush().await;
}

async fn expect_eof(reader: &mut OwnedReadHalf) -> bool {
    let mut byte = [0u8; 1];
    matches!(
        tokio::time::timeout(EVENT_WINDOW, reader.read(&mut byte)).await,
        Ok(Ok(0) | Err(_))
    )
}

fn length_prefixed(msg_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + payload.len());
    out.push(msg_type);
    out.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    out.extend_from_slice(payload);
    out
}

fn file_chunk_message(file_name: &str) -> Vec<u8> {
    let chunk = serde_json::json!({
        "transfer_id": 7u32,
        "file_name": file_name,
        "offset": 0u64,
        "total_bytes": 1u64,
        "data": [65u8],
        "is_last": true,
    });
    length_prefixed(251, &serde_json::to_vec(&chunk).unwrap())
}

async fn read_pong(reader: &mut OwnedReadHalf) {
    let msg_type = tokio::time::timeout(EVENT_WINDOW, reader.read_u8())
        .await
        .expect("no reply to Ping")
        .unwrap();
    assert_eq!(msg_type, 252);
    let len = reader.read_u32().await.unwrap() as usize;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await.unwrap();
    match serde_json::from_slice::<OrchardWireControl>(&payload).unwrap() {
        OrchardWireControl::Pong { .. } => {}
        other => panic!("expected Pong, got {other:?}"),
    }
}

#[tokio::test]
async fn rejects_oversized_cut_text() {
    let mut server = TestServer::start(false).await;
    let client = server.connect().await;
    server.drain_connected().await;

    let (mut reader, writer) = client.into_split();
    let mut message = vec![6u8, 0, 0, 0];
    let len = MAX_CUT_TEXT_LEN + 10;
    message.extend_from_slice(&len.to_be_bytes());
    message.extend(std::iter::repeat_n(b'A', len as usize));
    tokio::spawn(spawn_payload(writer, message));

    assert_no_control_events(&mut server.events).await;
    assert!(
        expect_eof(&mut reader).await,
        "session must close after an oversized ClientCutText"
    );
    server.handle.stop();
}

#[tokio::test]
async fn rejects_oversized_file_chunk() {
    let mut server = TestServer::start(false).await;
    let client = server.connect().await;
    server.drain_connected().await;

    // A valid JSON chunk whose file name alone pushes the payload past the cap.
    let big_name = "A".repeat(usize::try_from(MAX_FILE_CHUNK_LEN).unwrap() + 1024);
    let message = file_chunk_message(&big_name);
    assert!(message.len() - 5 > usize::try_from(MAX_FILE_CHUNK_LEN).unwrap());

    let (mut reader, writer) = client.into_split();
    tokio::spawn(spawn_payload(writer, message));

    assert_no_control_events(&mut server.events).await;
    assert!(
        expect_eof(&mut reader).await,
        "session must close after an oversized FileChunk"
    );
    server.handle.stop();
}

#[tokio::test]
async fn rejects_oversized_wire_control() {
    let mut server = TestServer::start(false).await;
    let client = server.connect().await;
    server.drain_connected().await;

    let mode = "A".repeat(usize::try_from(MAX_WIRE_CONTROL_LEN).unwrap() + 1);
    let payload = serde_json::to_vec(&OrchardWireControl::SetQualityMode { mode }).unwrap();
    let message = length_prefixed(252, &payload);
    assert!(message.len() - 5 > usize::try_from(MAX_WIRE_CONTROL_LEN).unwrap());

    let (mut reader, writer) = client.into_split();
    tokio::spawn(spawn_payload(writer, message));

    assert_no_control_events(&mut server.events).await;
    assert!(
        expect_eof(&mut reader).await,
        "session must close after an oversized OrchardWireControl"
    );
    server.handle.stop();
}

#[tokio::test]
async fn view_only_cannot_inject_after_oversized_control() {
    let mut server = TestServer::start(true).await;
    let client = server.connect().await;
    server.drain_connected().await;

    let injected = file_chunk_message("injected.txt");
    let mut message = vec![252u8];
    let declared = usize::try_from(MAX_WIRE_CONTROL_LEN).unwrap() + injected.len();
    message.extend_from_slice(&u32::try_from(declared).unwrap().to_be_bytes());
    message.extend(std::iter::repeat_n(
        b' ',
        usize::try_from(MAX_WIRE_CONTROL_LEN).unwrap(),
    ));
    message.extend_from_slice(&injected);

    let (mut reader, writer) = client.into_split();
    tokio::spawn(spawn_payload(writer, message));

    assert_no_control_events(&mut server.events).await;
    assert!(
        expect_eof(&mut reader).await,
        "an oversized control must end the session instead of leaving payload bytes in the stream"
    );
    server.handle.stop();
}

#[tokio::test]
async fn view_only_rejects_file_chunk() {
    let mut server = TestServer::start(true).await;
    let client = server.connect().await;
    server.drain_connected().await;

    let (mut reader, mut writer) = client.into_split();
    let message = file_chunk_message("injected.txt");
    writer.write_all(&message).await.unwrap();
    writer.flush().await.unwrap();

    assert_no_control_events(&mut server.events).await;

    // The connection must still be aligned: a Ping still gets its Pong.
    let ping = serde_json::to_vec(&OrchardWireControl::Ping { timestamp_us: 42 }).unwrap();
    writer
        .write_all(&length_prefixed(252, &ping))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    read_pong(&mut reader).await;
    server.handle.stop();
}

#[tokio::test]
async fn view_only_rejects_key_and_pointer() {
    let mut server = TestServer::start(true).await;
    let client = server.connect().await;
    server.drain_connected().await;

    let (mut reader, mut writer) = client.into_split();
    let mut key = vec![4u8, 1, 0, 0];
    key.extend_from_slice(&0x0041u32.to_be_bytes());
    let pointer = [5u8, 1, 0, 10, 0, 20];
    writer.write_all(&key).await.unwrap();
    writer.write_all(&pointer).await.unwrap();
    writer.flush().await.unwrap();

    assert_no_control_events(&mut server.events).await;

    let ping = serde_json::to_vec(&OrchardWireControl::Ping { timestamp_us: 7 }).unwrap();
    writer
        .write_all(&length_prefixed(252, &ping))
        .await
        .unwrap();
    writer.flush().await.unwrap();
    read_pong(&mut reader).await;
    server.handle.stop();
}

#[tokio::test]
async fn shared_frames_reach_viewers() {
    let (frame_tx, _frame_rx) = broadcast::channel(4);
    let (event_tx, events) = mpsc::channel(32);
    let config = HostConfig {
        bind_addr: "127.0.0.1".to_string(),
        port: 0,
        auth_mode: HostAuthMode::None,
        name: "RFB-Shared-Frame-Test".to_string(),
        width: 64,
        height: 48,
        default_view_only: false,
    };
    let handle = start_rfb_server_shared(config, frame_tx.clone(), event_tx)
        .await
        .expect("server start failed");
    let mut server = TestServer { handle, events };
    let client = server.connect().await;
    server.drain_connected().await;

    let rgba = vec![123u8; 64 * 48 * 4];
    frame_tx
        .send(SharedServerFrame::new(
            64,
            48,
            rgba.clone(),
            Vec::new(),
            None,
        ))
        .expect("frame send failed");

    let (mut reader, _writer) = client.into_split();
    assert_eq!(reader.read_u8().await.unwrap(), 0, "FramebufferUpdate");
    assert_eq!(reader.read_u8().await.unwrap(), 0, "padding");
    assert_eq!(reader.read_u16().await.unwrap(), 1, "one rectangle");
    let rect = (
        reader.read_u16().await.unwrap(),
        reader.read_u16().await.unwrap(),
        reader.read_u16().await.unwrap(),
        reader.read_u16().await.unwrap(),
        reader.read_i32().await.unwrap(),
    );
    assert_eq!(rect, (0, 0, 64, 48, 0), "full raw rectangle");
    let mut pixels = vec![0u8; rgba.len()];
    reader.read_exact(&mut pixels).await.unwrap();
    assert_eq!(pixels, rgba);

    server.handle.stop();
}

#[tokio::test]
async fn idle_timeout_drops_client() {
    let mut server = TestServer::start_with_timeouts(
        false,
        Duration::from_secs(5),
        Some(Duration::from_millis(100)),
    )
    .await;
    let client = server.connect().await;
    server.drain_connected().await;

    // Keep the write half alive so the only source of EOF is the host's idle
    // deadline, not our own shutdown.
    let (mut reader, _writer) = client.into_split();
    assert!(
        expect_eof(&mut reader).await,
        "an idle guest must be disconnected after its deadline"
    );
    server.handle.stop();
}
