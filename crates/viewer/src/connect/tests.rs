#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::*;

#[test]
fn a_single_codec_hello_matches_the_tauri_fifteen_byte_payload() {
    let request = ConnectRequest::new("host", 5901);
    let (desired, mask) = request.codec.hello_codecs();
    let hello = Hello {
        version: 1,
        codec: desired,
        flags: 0,
        width: request.width,
        height: request.height,
        fps: request.fps,
        bitrate_kbps: request.bitrate_kbps,
        quality: request.quality,
        codec_mask: mask,
        udp_port: None,
        udp_session: None,
    };
    let payload = hello.encode_payload();
    // version 1, H.264, no flags, 1920x1080, 60 fps, 20000 kbps, quality 72.
    assert_eq!(
        payload,
        vec![
            0, 1, 1, 0, 0x07, 0x80, 0x04, 0x38, 0, 60, 0, 0, 0x4e, 0x20, 72
        ]
    );
    assert_eq!(hello.packet()[4], oyna_protocol::TYPE_HELLO);
}

#[test]
fn an_offered_set_asks_for_av1_first_and_carries_the_mask() {
    let (desired, mask) = CodecRequest::Offer(CodecSet::ALL).hello_codecs();
    assert_eq!(desired, Codec::Av1.wire_id());
    assert_eq!(mask, Some(0b111));
}

#[test]
fn a_zero_point_size_falls_back_to_the_video_size() {
    assert_eq!(point_extent(0.0, 1280), 1280.0);
    assert_eq!(point_extent(f32::NAN, 720), 720.0);
    assert_eq!(point_extent(2560.4, 1280), 2560.0);
}

fn standby_socket(viewer: &ViewerRuntime, request: &ConnectRequest) -> tokio::io::DuplexStream {
    let (client, server) = tokio::io::duplex(4096);
    let (read_half, write_half) = tokio::io::split(Box::new(client) as session::BoxedStream);
    viewer.preconnect_pool.lock().ready = Some(PreconnectedEntry {
        request: request.clone(),
        device: None,
        created_at: std::time::Instant::now(),
        session: OpenedSession {
            standby: true,
            info: StreamInfo {
                width: 640,
                height: 360,
                fps: 30,
                codec: Codec::H264,
                encrypted: false,
                media: MediaTransport::Tcp,
                display_id: 0,
                point_width: 640.0,
                point_height: 360.0,
                input_space: InputSpace::VideoPixels,
                udp_source_port: 0,
                uplink_nack: false,
                tls_resumed: false,
                connect_duration_ms: 0,
            },
            read_half,
            write_half,
            udp: None,
            device: None,
            host_key: None,
            wifi_guard: None,
        },
    });
    server
}

#[tokio::test]
async fn broken_standby_falls_back_to_the_original_authentication() {
    struct Empty;
    impl SessionSink for Empty {}

    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let mut request = ConnectRequest::new("127.0.0.1", 0);
    request.auth = Auth::Device;
    drop(standby_socket(&viewer, &request));
    assert!(matches!(
        viewer.connect(&request, Arc::new(Empty)).await,
        Err(ViewerError::NoIdentity { .. })
    ));
}

#[tokio::test]
async fn standby_is_activated_before_native_setup_even_on_one_thread() {
    use std::pin::Pin;
    use std::task::{Context, Waker};
    use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};
    use tokio::sync::Mutex;

    struct Setup(Mutex<tokio::io::DuplexStream>);
    impl SessionSink for Setup {
        fn on_info(&self, _: &StreamInfo) {
            let mut server = self.0.try_lock().unwrap();
            let mut bytes = [0; 64];
            let mut packet = ReadBuf::new(&mut bytes);
            let mut cx = Context::from_waker(Waker::noop());
            assert!(
                Pin::new(&mut *server)
                    .poll_read(&mut cx, &mut packet)
                    .is_ready()
            );
            assert_eq!(
                packet.filled(),
                oyna_protocol::ControlEvent {
                    command: oyna_protocol::CONTROL_ACTIVATE,
                    value: 0,
                }
                .packet()
            );
        }
    }
    let viewer = ViewerRuntime::new().with_isolated_preconnect_pool();
    let request = ConnectRequest::new("127.0.0.1", 0);
    let setup = Arc::new(Setup(Mutex::new(standby_socket(&viewer, &request))));
    let handle = viewer.connect(&request, setup.clone()).await.unwrap();
    // The normal writer must not activate the same connection twice.
    let mut server = setup.0.lock().await;
    let next = oyna_protocol::ControlEvent {
        command: oyna_protocol::CONTROL_REQUEST_CAPABILITIES,
        value: 0,
    }
    .packet();
    let mut actual = vec![0; next.len()];
    tokio::time::timeout(Duration::from_secs(1), server.read_exact(&mut actual))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(actual, next);
    handle.close();
}
