#![expect(clippy::manual_assert, reason = "test code may use unwrap")]
use super::messages::ClientMessage;
use super::messages::WireChunk;
use super::messages::read_bounded;
use super::*;
use crate::limits::MAX_CUT_TEXT_LEN;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[test]
fn test_encode_raw_rect_dimensions() {
    // 100 x 100 frame
    let rgba = vec![255u8; 100 * 100 * 4];
    let rect_bytes = encode_raw_rect(&rgba, 100, 10, 10, 20, 30);
    assert_eq!(rect_bytes.len(), 20 * 30 * 4);
}

#[test]
fn test_encode_zrle_rect_compresses() {
    let rgba = vec![128u8; 64 * 64 * 4];
    let zrle_bytes = encode_zrle_rect(&rgba, 64, 0, 0, 64, 64).expect("zrle encode failed");
    // Prefix length (4 bytes) + compressed payload
    assert!(zrle_bytes.len() >= 4);
    let len = u32::from_be_bytes(zrle_bytes[0..4].try_into().unwrap()) as usize;
    assert_eq!(zrle_bytes.len() - 4, len);
    // Solid color 64x64 compresses to small payload (< 100 bytes)
    assert!(len < 100);
}

#[test]
fn test_host_auth_mode_serialization() {
    let mode = HostAuthMode::Pin("123456".to_string());
    let json = serde_json::to_string(&mode).unwrap();
    let parsed: HostAuthMode = serde_json::from_str(&json).unwrap();
    assert_eq!(mode, parsed);
}

#[tokio::test]
async fn test_zrle_encode_decode_multi_rect_roundtrip() {
    use crate::decoder::FrameDecoder;

    let width = 128u16;
    let height = 128u16;
    let mut decoder = FrameDecoder::new(width, height);

    // Frame with varying colors to test multi-tile, palette, and raw
    let mut frame_rgba = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height as usize {
        for x in 0..width as usize {
            let idx = (y * (width as usize) + x) * 4;
            frame_rgba[idx] = (x * 2) as u8; // R
            frame_rgba[idx + 1] = (y * 2) as u8; // G
            frame_rgba[idx + 2] = 128; // B
            frame_rgba[idx + 3] = 255; // A
        }
    }

    let rects = vec![
        (0u16, 0u16, 64u16, 64u16),
        (64u16, 0u16, 64u16, 64u16),
        (0u16, 64u16, 128u16, 64u16),
    ];

    let mut compressor = flate2::Compress::new(flate2::Compression::default(), true);

    for (rx, ry, rw, rh) in rects {
        let encoded = encode_zrle_rect_stream(&mut compressor, &frame_rgba, width, rx, ry, rw, rh)
            .expect("ZRLE stream encode failed");
        println!(
            "rect ({rx}, {ry}, {rw}, {rh}): encoded len = {}",
            encoded.len()
        );

        let mut cursor = std::io::Cursor::new(encoded);
        let update = match decoder
            .decode_rect(&mut cursor, rx, ry, rw, rh, 16)
            .await
            .expect("ZRLE stream decode failed")
            .expect("Expected DecodedUpdate")
        {
            crate::decoder::DecodedUpdate::Rect(r) => r,
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        };

        assert_eq!(update.x, rx);
        assert_eq!(update.y, ry);
        assert_eq!(update.width, rw);
        assert_eq!(update.height, rh);

        // Verify decoded pixels match original frame_rgba
        let mut expected = Vec::with_capacity((rw as usize) * (rh as usize) * 4);
        for row in 0..rh as usize {
            let y = ry as usize + row;
            let start = (y * (width as usize) + rx as usize) * 4;
            let len = (rw as usize) * 4;
            expected.extend_from_slice(&frame_rgba[start..start + len]);
        }

        if update.rgba.len() != expected.len() {
            panic!(
                "Length mismatch: got {}, expected {}",
                update.rgba.len(),
                expected.len()
            );
        }
        println!(
            "rect ({rx}, {ry}, {rw}, {rh}) pixel 0: got {:?}, exp {:?}",
            &update.rgba[0..4],
            &expected[0..4]
        );
        for (idx, (got, exp)) in update.rgba.iter().zip(&expected).enumerate() {
            if got != exp {
                let pixel_idx = idx / 4;
                let channel = match idx % 4 {
                    0 => "R",
                    1 => "G",
                    2 => "B",
                    3 => "A",
                    _ => "?",
                };
                panic!(
                    "Pixel mismatch at pixel {pixel_idx} channel {channel} (byte {idx}): got {got}, expected {exp}"
                );
            }
        }
    }
}

#[tokio::test]
async fn test_late_joiner_receives_initial_full_frame_when_stationary() {
    let (frame_tx, _) = broadcast::channel(16);
    let (guest_event_tx, _guest_event_rx) = mpsc::channel(16);

    let config = HostConfig {
        bind_addr: "127.0.0.1".to_string(),
        port: 0,
        auth_mode: HostAuthMode::None,
        name: "LateJoinerTest".to_string(),
        width: 800,
        height: 600,
        default_view_only: false,
    };

    let handle = start_rfb_server(config, frame_tx.clone(), guest_event_tx)
        .await
        .expect("server start failed");
    let port = handle.bound_port;

    let mut client_stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("client connect failed");

    // 1. Handshake
    let mut banner = [0u8; 12];
    client_stream.read_exact(&mut banner).await.unwrap();
    client_stream.write_all(b"RFB 003.008\n").await.unwrap();

    // 2. Security (None = 1)
    let _sec_count = client_stream.read_u8().await.unwrap();
    let _sec_type = client_stream.read_u8().await.unwrap();
    client_stream.write_u8(1).await.unwrap();
    client_stream.flush().await.unwrap();

    let mut sec_result = [0u8; 4];
    client_stream.read_exact(&mut sec_result).await.unwrap();
    assert_eq!(sec_result, [0, 0, 0, 0]);

    // 3. ClientInit (shared = 1)
    client_stream.write_u8(1).await.unwrap();

    // 4. ServerInit (24 bytes + name)
    let server_w = client_stream.read_u16().await.unwrap();
    let server_h = client_stream.read_u16().await.unwrap();
    assert_eq!((server_w, server_h), (800, 600));

    let mut pf_bytes = [0u8; 16];
    client_stream.read_exact(&mut pf_bytes).await.unwrap();
    let name_len = client_stream.read_u32().await.unwrap() as usize;
    let mut name_buf = vec![0u8; name_len];
    client_stream.read_exact(&mut name_buf).await.unwrap();

    // Broadcast a stationary frame with dirty_rects: vec![]
    let stationary_frame = ServerFrame {
        width: 800,
        height: 600,
        rgba: vec![100u8; 800 * 600 * 4],
        dirty_rects: Vec::new(),
        cursor_pos: None,
    };
    frame_tx.send(stationary_frame).unwrap();

    // Verify that the client receives FramebufferUpdate with 1 rectangle covering full screen (0, 0, 800, 600)
    let msg_type = client_stream.read_u8().await.unwrap();
    assert_eq!(msg_type, 0); // FramebufferUpdate
    let _pad = client_stream.read_u8().await.unwrap();
    let rect_count = client_stream.read_u16().await.unwrap();
    assert_eq!(rect_count, 1);

    let rx = client_stream.read_u16().await.unwrap();
    let ry = client_stream.read_u16().await.unwrap();
    let rw = client_stream.read_u16().await.unwrap();
    let rh = client_stream.read_u16().await.unwrap();
    assert_eq!((rx, ry, rw, rh), (0, 0, 800, 600));

    handle.stop();
}

#[tokio::test]
async fn test_orchard_xor_zstd_encoding_320_multi_frame_roundtrip() {
    use crate::decoder::{DecodedUpdate, FrameDecoder};

    let width = 64u16;
    let height = 64u16;
    let total_pixels = (width as usize) * (height as usize);
    let total_bytes = total_pixels * 4;

    // Frame 1: Full tile with gradient pixels
    let mut frame1_rgba = vec![0u8; total_bytes];
    for i in 0..total_pixels {
        let off = i * 4;
        frame1_rgba[off] = (i % 256) as u8;
        frame1_rgba[off + 1] = ((i / 256) % 256) as u8;
        frame1_rgba[off + 2] = 200;
        frame1_rgba[off + 3] = 255;
    }

    let mut prev_client_rgba = vec![0u8; total_bytes];
    let payload1 = encode_orchard_xor_rect(
        &frame1_rgba,
        &mut prev_client_rgba,
        width,
        0,
        0,
        width,
        height,
        false,
        true,
    )
    .expect("Frame 1 Zstd encode failed");

    let mut wire1 = Vec::new();
    wire1.extend_from_slice(&(payload1.len() as u32).to_be_bytes());
    wire1.extend_from_slice(&payload1);

    let mut decoder = FrameDecoder::new(width, height);
    let update1 = decoder
        .decode_rect(&mut std::io::Cursor::new(&wire1), 0, 0, width, height, -320)
        .await
        .expect("decode rect failed")
        .expect("expected DecodedUpdate");

    match update1 {
        DecodedUpdate::Rect(r) => {
            assert_eq!(r.x, 0);
            assert_eq!(r.y, 0);
            assert_eq!(r.width, width);
            assert_eq!(r.height, height);
            assert_eq!(r.rgba, frame1_rgba);
        }
        other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
    }

    // Frame 2: Sparse 10-pixel change
    let mut frame2_rgba = frame1_rgba.clone();
    for i in 0..10 {
        let off = i * 4;
        frame2_rgba[off] = 255;
        frame2_rgba[off + 1] = 0;
        frame2_rgba[off + 2] = 128;
        frame2_rgba[off + 3] = 255;
    }

    let payload2 = encode_orchard_xor_rect(
        &frame2_rgba,
        &mut prev_client_rgba,
        width,
        0,
        0,
        width,
        height,
        false,
        false,
    )
    .expect("Frame 2 Zstd encode failed");

    // Verify high compression ratio: payload2 should be < 150 bytes vs 16,384 raw bytes!
    assert!(
        payload2.len() < 150,
        "Frame 2 sparse delta payload should be < 150 bytes, got {}",
        payload2.len()
    );

    let mut wire2 = Vec::new();
    wire2.extend_from_slice(&(payload2.len() as u32).to_be_bytes());
    wire2.extend_from_slice(&payload2);

    let update2 = decoder
        .decode_rect(&mut std::io::Cursor::new(&wire2), 0, 0, width, height, -320)
        .await
        .expect("decode rect failed")
        .expect("expected DecodedUpdate");

    match update2 {
        DecodedUpdate::Rect(r) => {
            assert_eq!(r.rgba, frame2_rgba);
        }
        other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
    }

    // Frame 3: Test LZ4 mode (use_lz4: true)
    let mut frame3_rgba = frame2_rgba.clone();
    for i in 10..20 {
        let off = i * 4;
        frame3_rgba[off] = 12;
        frame3_rgba[off + 1] = 34;
        frame3_rgba[off + 2] = 56;
        frame3_rgba[off + 3] = 255;
    }

    let payload3 = encode_orchard_xor_rect(
        &frame3_rgba,
        &mut prev_client_rgba,
        width,
        0,
        0,
        width,
        height,
        true,
        false,
    )
    .expect("Frame 3 LZ4 encode failed");

    let mut wire3 = Vec::new();
    wire3.extend_from_slice(&(payload3.len() as u32).to_be_bytes());
    wire3.extend_from_slice(&payload3);

    let update3 = decoder
        .decode_rect(&mut std::io::Cursor::new(&wire3), 0, 0, width, height, -320)
        .await
        .expect("decode rect failed")
        .expect("expected DecodedUpdate");

    match update3 {
        DecodedUpdate::Rect(r) => {
            assert_eq!(r.rgba, frame3_rgba);
        }
        other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
    }
}

#[tokio::test]
async fn test_orchard_xor_zstd_keyframe_recovery_after_corrupted_canvas() {
    use crate::decoder::{DecodedUpdate, FrameDecoder};

    let width = 64u16;
    let height = 64u16;
    let total_bytes = (width as usize) * (height as usize) * 4;

    // Decoder starts with corrupted/glitched canvas data (e.g. 0xA5 noise)
    let mut decoder = FrameDecoder::new(width, height);
    decoder.canvas_rgba.fill(0xA5);

    // Clean frame on server
    let mut clean_frame = vec![0u8; total_bytes];
    for (i, byte) in clean_frame.iter_mut().enumerate() {
        *byte = ((i * 7 + 13) % 256) as u8;
    }

    let mut prev_client_rgba = vec![0u8; total_bytes];
    // Request keyframe (is_keyframe = true, e.g. send_full)
    let keyframe_payload = encode_orchard_xor_rect(
        &clean_frame,
        &mut prev_client_rgba,
        width,
        0,
        0,
        width,
        height,
        false,
        true,
    )
    .expect("Keyframe encode failed");

    // Verify keyframe flag (flags & 0x01 == 0)
    assert_eq!(
        keyframe_payload[0] & 0x01,
        0x00,
        "Keyframe must have is_xor_delta = false (flags & 0x01 == 0)"
    );

    let mut wire = Vec::new();
    wire.extend_from_slice(&(keyframe_payload.len() as u32).to_be_bytes());
    wire.extend_from_slice(&keyframe_payload);

    let update = decoder
        .decode_rect(&mut std::io::Cursor::new(&wire), 0, 0, width, height, -320)
        .await
        .expect("decode rect failed")
        .expect("expected DecodedUpdate");

    match update {
        DecodedUpdate::Rect(r) => {
            assert_eq!(r.rgba, clean_frame, "Decoded rect must match clean frame");
        }
        other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
    }

    // Entire decoder canvas must be healed from 0xA5 garbage to clean_frame
    assert_eq!(
        decoder.canvas_rgba, clean_frame,
        "Canvas must be fully healed by keyframe"
    );
}

#[tokio::test(start_paused = true)]
async fn handshake_times_out() {
    let config = HostConfig {
        bind_addr: "127.0.0.1".to_string(),
        port: 0,
        auth_mode: HostAuthMode::None,
        name: "HandshakeTimeoutTest".to_string(),
        width: 64,
        height: 48,
        default_view_only: false,
    };
    let (_client, server) = tokio::io::duplex(1024);
    let task = tokio::spawn(run_client_session_for_fuzz(
        server,
        config,
        HANDSHAKE_TIMEOUT,
        None,
    ));

    // Let the session write its banner and block on the client banner.
    tokio::task::yield_now().await;
    tokio::time::advance(HANDSHAKE_TIMEOUT + std::time::Duration::from_millis(1)).await;

    let result = task.await.expect("session task panicked");
    assert!(
        matches!(result, Err(RfbError::HandshakeTimeout(_))),
        "expected HandshakeTimeout, got {result:?}"
    );
}

#[tokio::test]
async fn read_bounded_rejects_four_gib_before_allocating() {
    let mut empty: &[u8] = &[];
    let err = read_bounded(&mut empty, u32::MAX, MAX_CUT_TEXT_LEN, "ClientCutText")
        .await
        .expect_err("4 GiB length must be rejected");
    match err {
        RfbError::MessageTooLarge { what, len, max } => {
            assert_eq!(what, "ClientCutText");
            assert_eq!(len, u32::MAX);
            assert_eq!(max, MAX_CUT_TEXT_LEN);
        }
        other => panic!("expected MessageTooLarge, got {other:?}"),
    }
}

#[test]
fn view_only_gate_covers_every_state_changing_message() {
    assert!(
        ClientMessage::Key {
            down: true,
            keysym: 0x41
        }
        .requires_control()
    );
    assert!(
        ClientMessage::Pointer {
            button_mask: 1,
            x: 0,
            y: 0
        }
        .requires_control()
    );
    assert!(ClientMessage::CutText(Vec::new()).requires_control());
    assert!(
        ClientMessage::FileChunk(WireChunk {
            transfer_id: 1,
            file_name: "x".to_string(),
            offset: 0,
            total_bytes: 1,
            data: vec![1],
            is_last: true,
        })
        .requires_control()
    );
    assert!(
        ClientMessage::Control(OrchardWireControl::SetQualityMode {
            mode: "HighFramerate".to_string()
        })
        .requires_control()
    );
    assert!(
        ClientMessage::Control(OrchardWireControl::SwitchDisplay { display_id: 1 })
            .requires_control()
    );

    // Read-only / self-describing messages are not gated.
    assert!(!ClientMessage::EnableContinuousUpdates.requires_control());
    assert!(!ClientMessage::FramebufferUpdateRequest { full: true }.requires_control());
    assert!(
        !ClientMessage::Control(OrchardWireControl::Ping { timestamp_us: 0 }).requires_control()
    );
}

#[test]
fn shared_frame_clone_does_not_copy_pixels() {
    let rgba: Arc<[u8]> = vec![7u8; 64 * 48 * 4].into();
    let frame = SharedServerFrame::new(
        64,
        48,
        Arc::clone(&rgba),
        vec![ServerRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }],
        Some((3, 4)),
    );
    let clone = frame.clone();
    assert!(Arc::ptr_eq(&frame.rgba, &clone.rgba));
    assert_eq!(clone.rgba.len(), 64 * 48 * 4);
    assert_eq!(clone.dirty_rects, frame.dirty_rects);
    assert_eq!(clone.cursor_pos, Some((3, 4)));
}

#[test]
fn xor_rect_out_of_bounds_errors() {
    let frame = vec![7u8; 16 * 16 * 4];
    let mut prev = vec![0u8; 16 * 16 * 4];

    // Rect crosses the right edge: 14 + 4 > 16.
    let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 14, 14, 4, 4, false, true)
        .expect_err("rect past the right edge must be rejected");
    assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");

    // Rect crosses the bottom edge: 14 + 4 > 16.
    let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 0, 14, 4, 4, false, true)
        .expect_err("rect past the bottom edge must be rejected");
    assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");

    // Rect wider than the whole frame.
    let err = encode_orchard_xor_rect(&frame, &mut prev, 16, 0, 0, 17, 4, false, true)
        .expect_err("oversized rect must be rejected");
    assert!(matches!(err, RfbError::RectOutOfBounds(_)), "got {err:?}");
}

#[tokio::test]
async fn test_zrle_palette_boundary_encodes_and_roundtrips() {
    use crate::decoder::{DecodedUpdate, FrameDecoder};

    let width = 64u16;
    let height = 64u16;
    for colors in [16usize, 17] {
        let mut frame = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..usize::from(height) {
            for x in 0..usize::from(width) {
                let index = (x + y * usize::from(width)) % colors;
                let off = (y * usize::from(width) + x) * 4;
                frame[off] = (index * 13) as u8;
                frame[off + 1] = (index * 7) as u8;
                frame[off + 2] = (index * 3) as u8;
                frame[off + 3] = 255;
            }
        }

        let encoded =
            encode_zrle_rect(&frame, width, 0, 0, width, height).expect("ZRLE encode failed");
        let mut decoder = FrameDecoder::new(width, height);
        let update = decoder
            .decode_rect(&mut std::io::Cursor::new(encoded), 0, 0, width, height, 16)
            .await
            .expect("ZRLE decode failed")
            .expect("expected rect");
        match update {
            DecodedUpdate::Rect(rect) => assert_eq!(
                rect.rgba, frame,
                "palette boundary roundtrip failed for {colors} colours"
            ),
            other => panic!("expected rect, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn test_server_cut_text_roundtrip() {
    use crate::decoder::FrameDecoder;
    use crate::{CountingReader, RfbReader, ServerEvent};
    use tokio::io::AsyncWriteExt;

    let sample_text = "OrchardPane clipboard host-to-guest sync 🚀";
    let cut_pkt = build_server_cut_text(sample_text);
    assert_eq!(cut_pkt[0], 3, "Message type must be 3 (ServerCutText)");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (server_stream, _) = listener.accept().await.unwrap();
    let (read_half, _write_half) = server_stream.into_split();
    let mut rfb_reader = RfbReader {
        reader: CountingReader::new(read_half),
        decoder: FrameDecoder::new(64, 64),
    };

    client.write_all(&cut_pkt).await.unwrap();
    client.flush().await.unwrap();

    let event = rfb_reader.read_next_event().await.expect("read_next_event");
    match event {
        ServerEvent::RemoteClipboard(text) => {
            assert_eq!(text, sample_text);
        }
        other => panic!("Expected ServerEvent::RemoteClipboard, got {other:?}"),
    }
}
