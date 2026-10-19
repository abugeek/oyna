//! End-to-End (E2E) Integration Test Suite for OrchardPane.
//!
//! Verifies the entire multi-crate pipeline:
//! 1. RFB 3.8 host-guest handshake, PIN authentication, frame transmission, and input capture.
//! 2. Loopback guard blocking self-connections to prevent the infinite mirror recursion bug.
//! 3. OrchardStream SIMD XOR delta compression, adaptive QoS, and FEC multicast recovery.
//! 4. Mac Input Bridge shortcuts, modifier state auto-draining, and chord synthesis.
//! 5. LAN Bonjour discovery deduplication, IP scoring, and loopback isolation.
//! 6. Input Injector keysym translation and guest permissions gating.

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_sign_loss,
    clippy::unnecessary_wraps,
    clippy::assert_is_empty,
    clippy::bool_assert_comparison,
    clippy::ignored_unit_patterns,
    clippy::collapsible_match
)]
mod tests {
    use std::net::IpAddr;
    use std::time::Duration;

    use orchardpane_bonjour_discovery::{
        clean_service_fullname, is_local_address, pick_primary_ip,
    };
    use orchardpane_input_injector::keysym::keysym_to_win_vk;
    use orchardpane_input_injector::GuestPermission;
    use orchardpane_mac_input_bridge::{MacInputBridge, MacInputConfig};
    use orchardpane_orchard_stream::multicast::{FecDecoder, FecEncoder};
    use orchardpane_orchard_stream::protocol::ControlMessage;
    use orchardpane_orchard_stream::{StreamEngine, StreamingQualityMode};
    use orchardpane_rfb_protocol::auth::compute_vnc_response;
    use orchardpane_rfb_protocol::decoder::{DecodedUpdate, FrameDecoder};
    use orchardpane_rfb_protocol::{
        connect_split, start_rfb_server, Credentials, GuestEvent, HostAuthMode, HostConfig,
        OrchardWireControl, RfbError, ServerFrame, ServerRect, WireDisplayInfo,
    };
    use orchardpane_screen_capture::differ::{compute_dirty_rects_64x64, Rect};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::{broadcast, mpsc};

    /// E2E TEST 1: Loopback Mirror Guard (BUG-02).
    /// Asserts that connecting from a local address to a local RFB server is
    /// intercepted and rejected with an explicit self-connection error.
    #[tokio::test]
    async fn test_e2e_rfb_loopback_guard_prevents_mirror_recursion(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (frame_tx, _) = broadcast::channel(16);
        let (guest_event_tx, _guest_event_rx) = mpsc::channel(16);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 5930,
            auth_mode: HostAuthMode::None,
            name: "E2E-Host-Loopback".to_string(),
            width: 1280,
            height: 720,
            default_view_only: false,
        };

        let handle = start_rfb_server(config, frame_tx, guest_event_tx).await?;
        let port = handle.bound_port;

        let creds = Credentials {
            username: None,
            password: String::new(),
        };

        let connect_result = connect_split("127.0.0.1", port, &creds).await;
        match connect_result {
            Err(RfbError::AuthFailed(msg)) => {
                assert!(
                    msg.contains("Self-connection blocked")
                        && msg.contains("mirror recursion loop"),
                    "Expected self-connection block message, got: {msg}"
                );
            }
            other => {
                panic!("Expected RfbError::AuthFailed for self-connection, got: {other:?}");
            }
        }

        handle.stop();
        Ok(())
    }

    /// E2E TEST 2: RFB 3.8 Server & Client Handshake, PIN Authentication,
    /// Screen Diffing, Frame Updates, and Input Injection.
    #[tokio::test]
    async fn test_e2e_rfb_full_handshake_frames_and_input() -> Result<(), Box<dyn std::error::Error>>
    {
        let pin = "889900";
        let (frame_tx, _) = broadcast::channel(16);
        let (guest_event_tx, mut guest_event_rx) = mpsc::channel(16);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 5940,
            auth_mode: HostAuthMode::Pin(pin.to_string()),
            name: "OrchardPane-E2E-Studio".to_string(),
            width: 1920,
            height: 1080,
            default_view_only: false,
        };

        let handle = start_rfb_server(config, frame_tx.clone(), guest_event_tx).await?;
        let port = handle.bound_port;

        // Connect a raw TCP client
        let mut client_stream = TcpStream::connect(("127.0.0.1", port)).await?;

        // 1. Handshake banner
        let mut banner = [0u8; 12];
        client_stream.read_exact(&mut banner).await?;
        assert_eq!(&banner, b"RFB 003.008\n");

        client_stream.write_all(b"RFB 003.008\n").await?;
        client_stream.flush().await?;

        // 2. Security handshake
        let sec_count = client_stream.read_u8().await?;
        assert_eq!(sec_count, 1);
        let sec_type = client_stream.read_u8().await?;
        assert_eq!(sec_type, 2, "Expected Security Type 2 (VNC Auth)");

        client_stream.write_u8(2).await?;
        client_stream.flush().await?;

        // 3. Challenge-Response Authentication
        let mut challenge = [0u8; 16];
        client_stream.read_exact(&mut challenge).await?;
        let response = compute_vnc_response(&challenge, pin)?;
        client_stream.write_all(&response).await?;
        client_stream.flush().await?;

        let sec_result = client_stream.read_u32().await?;
        assert_eq!(sec_result, 0, "SecurityResult must be 0 (OK)");

        // 4. ClientInit & ServerInit
        client_stream.write_u8(1).await?; // shared-flag = 1
        client_stream.flush().await?;

        let server_w = client_stream.read_u16().await?;
        let server_h = client_stream.read_u16().await?;
        assert_eq!(server_w, 1920);
        assert_eq!(server_h, 1080);

        let mut pixel_format_bytes = [0u8; 16];
        client_stream.read_exact(&mut pixel_format_bytes).await?;
        assert_eq!(pixel_format_bytes[0], 32, "bits-per-pixel must be 32");

        let name_len = client_stream.read_u32().await? as usize;
        let mut name_buf = vec![0u8; name_len];
        client_stream.read_exact(&mut name_buf).await?;
        assert_eq!(String::from_utf8_lossy(&name_buf), "OrchardPane-E2E-Studio");

        // 5. Client sets encodings: Raw (0) and ZRLE (16)
        let mut enc_msg = Vec::new();
        enc_msg.push(2u8); // SetEncodings
        enc_msg.push(0u8); // padding
        enc_msg.extend_from_slice(&2u16.to_be_bytes()); // 2 encodings
        enc_msg.extend_from_slice(&0i32.to_be_bytes()); // Raw
        enc_msg.extend_from_slice(&16i32.to_be_bytes()); // ZRLE
        client_stream.write_all(&enc_msg).await?;
        client_stream.flush().await?;

        // 6. Client requests full framebuffer update
        let mut fbu_req = Vec::new();
        fbu_req.push(3u8); // FramebufferUpdateRequest
        fbu_req.push(0u8); // incremental = 0 (full)
        fbu_req.extend_from_slice(&0u16.to_be_bytes()); // x
        fbu_req.extend_from_slice(&0u16.to_be_bytes()); // y
        fbu_req.extend_from_slice(&1920u16.to_be_bytes()); // w
        fbu_req.extend_from_slice(&1080u16.to_be_bytes()); // h
        client_stream.write_all(&fbu_req).await?;
        client_stream.flush().await?;

        // 7. Host uses screen_capture differ to detect dirty rects and broadcasts a frame
        let prev_rgba = vec![0u8; 1920 * 1080 * 4];
        let mut curr_rgba = prev_rgba.clone();
        // Native DXGI captured frame is BGRA: Blue=200, Green=100, Red=50, Alpha=255
        for y in 0..64 {
            for x in 0..64 {
                let off = (y * 1920 + x) * 4;
                curr_rgba[off] = 200; // Blue
                curr_rgba[off + 1] = 100; // Green
                curr_rgba[off + 2] = 50; // Red
                curr_rgba[off + 3] = 255; // Alpha
            }
        }

        let diff_rects = compute_dirty_rects_64x64(&prev_rgba, &curr_rgba, 1920, 1080);
        assert_eq!(
            diff_rects,
            vec![Rect {
                x: 0,
                y: 0,
                width: 64,
                height: 64
            }]
        );

        let broadcast_frame = ServerFrame {
            width: 1920,
            height: 1080,
            rgba: curr_rgba.clone(),
            dirty_rects: vec![ServerRect {
                x: diff_rects[0].x,
                y: diff_rects[0].y,
                width: diff_rects[0].width,
                height: diff_rects[0].height,
            }],
            cursor_pos: None,
        };

        frame_tx.send(broadcast_frame)?;

        // 8. Client receives FramebufferUpdate
        let msg_type = client_stream.read_u8().await?;
        assert_eq!(msg_type, 0, "Expected FramebufferUpdate (0)");
        let _pad = client_stream.read_u8().await?;
        let rect_count = client_stream.read_u16().await?;
        assert_eq!(rect_count, 1);

        let rx = client_stream.read_u16().await?;
        let ry = client_stream.read_u16().await?;
        let rw = client_stream.read_u16().await?;
        let rh = client_stream.read_u16().await?;
        let encoding = client_stream.read_i32().await?;
        assert_eq!((rx, ry, rw, rh), (0, 0, 1920, 1080));

        let mut decoder = FrameDecoder::new(1920, 1080);
        let decoded_opt = decoder
            .decode_rect(&mut client_stream, rx, ry, rw, rh, encoding)
            .await?;
        assert!(decoded_opt.is_some(), "Must decode rect successfully");

        match decoded_opt.unwrap() {
            DecodedUpdate::Rect(dr) => {
                assert_eq!((dr.x, dr.y, dr.width, dr.height), (0, 0, 1920, 1080));
                assert_eq!(dr.rgba[0..4], [50, 100, 200, 255]);
            }
            other => panic!("Expected DecodedUpdate::Rect, got: {other:?}"),
        }

        // 9. Client sends PointerEvent and KeyEvent
        let mut ptr_msg = Vec::new();
        ptr_msg.push(5u8); // PointerEvent
        ptr_msg.push(1u8); // button_mask = left button
        ptr_msg.extend_from_slice(&250u16.to_be_bytes());
        ptr_msg.extend_from_slice(&350u16.to_be_bytes());
        client_stream.write_all(&ptr_msg).await?;

        let mut key_msg = Vec::new();
        key_msg.push(4u8); // KeyEvent
        key_msg.push(1u8); // down = 1
        key_msg.extend_from_slice(&0u16.to_be_bytes()); // padding
        key_msg.extend_from_slice(&0x0041u32.to_be_bytes()); // 'A'
        client_stream.write_all(&key_msg).await?;
        client_stream.flush().await?;

        // 10. Server verifies received guest events
        let mut found_ptr = false;
        let mut found_key = false;

        for _ in 0..10 {
            tokio::select! {
                Some(event) = guest_event_rx.recv() => {
                    match event {
                        GuestEvent::Pointer { button_mask, x, y, .. } => {
                            if button_mask == 1 && x == 250 && y == 350 {
                                found_ptr = true;
                            }
                        }
                        GuestEvent::Key { down, keysym, .. } => {
                            if down && keysym == 0x0041 {
                                found_key = true;
                            }
                        }
                        _ => {}
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(100)) => {}
            }
            if found_ptr && found_key {
                break;
            }
        }

        assert!(found_ptr, "Host server must receive pointer event");
        assert!(found_key, "Host server must receive key event");

        handle.stop();
        Ok(())
    }

    /// E2E TEST 3: OrchardStream Engine Processing, SIMD XOR Delta,
    /// and Adaptive QoS.
    #[test]
    fn test_e2e_orchard_stream_engine_and_tile_codecs() -> Result<(), Box<dyn std::error::Error>> {
        let mut engine = StreamEngine::new(1920, 1080, StreamingQualityMode::UltraText);

        let w = 1920usize;
        let h = 1080usize;
        let initial_frame = vec![255u8; w * h * 4];

        // Process first full keyframe
        let out1 = engine.process_frame(&initial_frame, &[])?;
        assert!(
            out1.dirty_tile_count > 0,
            "First frame must have dirty tiles"
        );
        assert_eq!(engine.width, 1920);
        assert_eq!(engine.height, 1080);

        // Modify a 64x64 text region
        let mut typing_frame = initial_frame.clone();
        for y in 100..164 {
            for x in 100..164 {
                let off = (y * w + x) * 4;
                typing_frame[off] = 0; // Black text
                typing_frame[off + 1] = 0;
                typing_frame[off + 2] = 0;
            }
        }

        // Process second frame with small change
        let out2 = engine.process_frame(&typing_frame, &initial_frame)?;
        assert!(
            out2.dirty_tile_count > 0,
            "Incremental typing frame must emit dirty tiles"
        );

        // Verify quality mode switch
        engine.set_quality_mode(StreamingQualityMode::BalancedAdaptive);
        assert_eq!(
            engine.metrics.current_mode,
            StreamingQualityMode::BalancedAdaptive
        );

        // Verify QoS feedback reporting
        engine.handle_qos_feedback(&ControlMessage::QoSFeedback {
            rtt_ms: 1.2,
            decode_time_ms: 0.5,
            packet_loss_pct: 0.0,
            fps: 60,
        });
        assert!(engine.metrics.rtt_ms <= 1.5);

        Ok(())
    }

    /// E2E TEST 4: Multicast UDP Broadcast with Reed-Solomon/XOR FEC
    /// Packet Loss Recovery.
    #[test]
    fn test_e2e_multicast_fec_packet_loss_recovery() -> Result<(), Box<dyn std::error::Error>> {
        let mut encoder = FecEncoder::new(128, 4);
        let test_payload: Vec<u8> = (0..512).map(|i| (i % 256) as u8).collect();

        // Encode payload into packets with XOR parity
        let packets = encoder.encode_frame(&test_payload);
        assert!(!packets.is_empty());

        // Ingest packets into decoder with a packet dropped in group 1
        let mut decoder = FecDecoder::new();
        let mut recovered_bytes = Vec::new();

        // Drop the 2nd packet (data chunk 1), keep parity chunk
        for (i, pkt) in packets.into_iter().enumerate() {
            if i == 1 {
                continue; // Simulate packet loss
            }
            if let Some((_gid, data, _last)) = decoder.ingest_packet(pkt)? {
                recovered_bytes.extend_from_slice(&data);
            }
        }

        // Assert all original bytes were reconstructed via XOR parity FEC
        assert_eq!(
            recovered_bytes, test_payload,
            "FEC must reconstruct dropped packet payload"
        );

        Ok(())
    }

    /// E2E TEST 5: Mac Input Bridge Key Translation and Modifier Auto-Drain.
    #[test]
    fn test_e2e_mac_input_bridge_and_chords() -> Result<(), Box<dyn std::error::Error>> {
        let mut bridge = MacInputBridge::new(MacInputConfig {
            swap_ctrl_and_cmd: true,
            right_ctrl_is_terminal_ctrl: true,
            ..Default::default()
        });

        // Windows Ctrl+C -> macOS ⌘+C
        let sym = bridge.process_key_event("ControlLeft", None, true);
        assert_eq!(sym, Some(0xFFE7), "ControlLeft mapped to Meta_L");

        // Release on peer switch / blur
        let release_keys = bridge.drain_pressed_keys();
        assert_eq!(release_keys.len(), 1);
        assert_eq!(release_keys[0].keysym, 0xFFE7);
        assert!(!release_keys[0].down);

        // Terminal passthrough (Right-Ctrl remains Ctrl)
        let sym_r = bridge.process_key_event("ControlRight", None, true);
        assert_eq!(sym_r, Some(0xFFE4), "ControlRight stays Control_R");

        Ok(())
    }

    /// E2E TEST 6: Bonjour LAN Discovery Deduplication & Loopback Isolation.
    #[test]
    fn test_e2e_lan_discovery_dedup_and_isolation() -> Result<(), Box<dyn std::error::Error>> {
        // Local address identification
        assert!(is_local_address("127.0.0.1"));
        assert!(is_local_address("::1"));
        assert!(is_local_address("localhost"));
        assert!(!is_local_address("192.168.1.150"));

        // Primary IP selection prefers routable IPv4 over link-local IPv6
        let ip_v6: IpAddr = "fe80::abcd".parse()?;
        let ip_v4: IpAddr = "192.168.1.88".parse()?;
        let chosen = pick_primary_ip(&[ip_v6, ip_v4]);
        assert_eq!(chosen, Some(ip_v4));

        // Name cleaning
        assert_eq!(
            clean_service_fullname("Studio-Host._rfb._tcp.local."),
            "Studio-Host"
        );
        assert_eq!(
            clean_service_fullname("Studio-Orchard._orchardpane._tcp.local."),
            "Studio-Orchard"
        );

        Ok(())
    }

    /// E2E TEST 7: Input Injector Keysym Mapping and Guest Permissions.
    #[test]
    fn test_e2e_input_injector_keysym_and_permissions() -> Result<(), Box<dyn std::error::Error>> {
        // Test keysym to VK conversions
        assert_eq!(keysym_to_win_vk(0x0041), Some(0x41)); // 'A'
        assert_eq!(keysym_to_win_vk(0xFF0D), Some(0x0D)); // Return
        assert_eq!(keysym_to_win_vk(0xFF09), Some(0x09)); // Tab
        assert_eq!(keysym_to_win_vk(0xFF1B), Some(0x1B)); // Escape

        // Verify default guest permission allows full control
        let perm = GuestPermission::default();
        assert!(perm.allow_mouse);
        assert!(perm.allow_keyboard);
        assert!(perm.allow_clipboard);

        Ok(())
    }

    /// E2E TEST 8: OrchardStream SIMD XOR-Zstd Wire Negotiation, Live Ping/Pong Latency, and Quality Mode Switching.
    #[tokio::test]
    async fn test_e2e_orchard_stream_wire_negotiation_and_ping_pong(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (frame_tx, _) = broadcast::channel(16);
        let (guest_event_tx, mut guest_event_rx) = mpsc::channel(16);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: HostAuthMode::None,
            name: "OrchardPane-Stream-Test".to_string(),
            width: 128,
            height: 128,
            default_view_only: false,
        };

        let handle = start_rfb_server(config, frame_tx.clone(), guest_event_tx).await?;
        let port = handle.bound_port;

        let mut client_stream = TcpStream::connect(("127.0.0.1", port)).await?;

        // 1. Handshake banner
        let mut banner = [0u8; 12];
        client_stream.read_exact(&mut banner).await?;
        client_stream.write_all(b"RFB 003.008\n").await?;
        client_stream.flush().await?;

        // 2. Security handshake (None = 1)
        let _sec_count = client_stream.read_u8().await?;
        let _sec_type = client_stream.read_u8().await?;
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;

        let sec_result = client_stream.read_u32().await?;
        assert_eq!(sec_result, 0);

        // 3. ClientInit & ServerInit
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;

        let _w = client_stream.read_u16().await?;
        let _h = client_stream.read_u16().await?;
        let mut pf_bytes = [0u8; 16];
        client_stream.read_exact(&mut pf_bytes).await?;
        let name_len = client_stream.read_u32().await? as usize;
        let mut name_buf = vec![0u8; name_len];
        client_stream.read_exact(&mut name_buf).await?;

        // 4. Client advertises Encodings including OrchardXorZstd (-320)
        let mut enc_msg = Vec::new();
        enc_msg.push(2u8); // SetEncodings
        enc_msg.push(0u8);
        enc_msg.extend_from_slice(&2u16.to_be_bytes()); // 2 encodings
        enc_msg.extend_from_slice(&(-320i32).to_be_bytes()); // OrchardXorZstd (-320)
        enc_msg.extend_from_slice(&0i32.to_be_bytes()); // Raw (0)
        client_stream.write_all(&enc_msg).await?;
        client_stream.flush().await?;

        // 5. Test Ping/Pong live RTT control (msg_type 252)
        let ping_time: u64 = 1_700_000_123;
        let out_ping = OrchardWireControl::Ping {
            timestamp_us: ping_time,
        };
        let ping_json = serde_json::to_vec(&out_ping)?;
        let mut ping_msg = Vec::new();
        ping_msg.push(252u8);
        ping_msg.extend_from_slice(&(ping_json.len() as u32).to_be_bytes());
        ping_msg.extend_from_slice(&ping_json);
        client_stream.write_all(&ping_msg).await?;
        client_stream.flush().await?;

        // Read Pong reply from server
        let msg_type = client_stream.read_u8().await?;
        assert_eq!(msg_type, 252, "Expected Orchard Wire Control message (252)");
        let pong_len = client_stream.read_u32().await? as usize;
        let mut pong_buf = vec![0u8; pong_len];
        client_stream.read_exact(&mut pong_buf).await?;
        let recv_pong: OrchardWireControl = serde_json::from_slice(&pong_buf)?;
        match recv_pong {
            OrchardWireControl::Pong { timestamp_us } => {
                assert_eq!(timestamp_us, ping_time, "Pong timestamp must match Ping");
            }
            other => panic!("Expected Pong, got {other:?}"),
        }

        // 6. Test Quality Mode Change message (msg_type 252)
        let qual_ctrl = OrchardWireControl::SetQualityMode {
            mode: "LanBroadcast".to_string(),
        };
        let qual_json = serde_json::to_vec(&qual_ctrl)?;
        let mut qual_msg = Vec::new();
        qual_msg.push(252u8);
        qual_msg.extend_from_slice(&(qual_json.len() as u32).to_be_bytes());
        qual_msg.extend_from_slice(&qual_json);
        client_stream.write_all(&qual_msg).await?;
        client_stream.flush().await?;

        // Verify server emits GuestEvent::QualityModeChanged
        let mut found_quality_event = false;
        while let Ok(event) =
            tokio::time::timeout(Duration::from_millis(500), guest_event_rx.recv()).await
        {
            if let Some(GuestEvent::QualityModeChanged { mode, .. }) = event {
                assert_eq!(mode, "LanBroadcast");
                found_quality_event = true;
                break;
            }
        }
        assert!(
            found_quality_event,
            "Server must emit QualityModeChanged event"
        );

        // 7. Test OrchardXorZstd frame update (-320)
        let frame_data = vec![123u8; 128 * 128 * 4];
        let test_frame = ServerFrame {
            width: 128,
            height: 128,
            rgba: frame_data.clone(),
            dirty_rects: vec![ServerRect {
                x: 0,
                y: 0,
                width: 128,
                height: 128,
            }],
            cursor_pos: None,
        };
        frame_tx.send(test_frame)?;

        // Client receives FramebufferUpdate with encoding -320
        let fbu_type = client_stream.read_u8().await?;
        assert_eq!(fbu_type, 0, "Expected FramebufferUpdate (0)");
        let _pad = client_stream.read_u8().await?;
        let rect_count = client_stream.read_u16().await?;
        assert_eq!(rect_count, 1);

        let rx = client_stream.read_u16().await?;
        let ry = client_stream.read_u16().await?;
        let rw = client_stream.read_u16().await?;
        let rh = client_stream.read_u16().await?;
        let encoding = client_stream.read_i32().await?;
        assert_eq!((rx, ry, rw, rh), (0, 0, 128, 128));
        assert_eq!(
            encoding, -320,
            "Server must encode frame using OrchardXorZstd (-320)"
        );

        let mut decoder = FrameDecoder::new(128, 128);
        let decoded_update = decoder
            .decode_rect(&mut client_stream, rx, ry, rw, rh, encoding)
            .await?
            .ok_or("DecodedUpdate must be present")?;

        match decoded_update {
            DecodedUpdate::Rect(r) => {
                assert_eq!(
                    r.rgba, frame_data,
                    "Decoded pixels must match sent frame exactly"
                );
            }
            other => panic!("Expected DecodedUpdate::Rect, got {other:?}"),
        }

        handle.stop();
        Ok(())
    }

    #[tokio::test]
    async fn test_e2e_display_switching_and_host_clipboard_broadcast(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (frame_tx, _) = broadcast::channel(32);
        let (guest_event_tx, mut guest_event_rx) = mpsc::channel(32);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 0,
            auth_mode: HostAuthMode::None,
            name: "Multi-Display Host".to_string(),
            width: 1920,
            height: 1080,
            default_view_only: false,
        };

        let handle = start_rfb_server(config, frame_tx.clone(), guest_event_tx).await?;
        let port = handle.bound_port;

        let mut client_stream = TcpStream::connect(("127.0.0.1", port)).await?;

        // 1. Handshake RFB 003.008
        let mut proto_buf = [0u8; 12];
        client_stream.read_exact(&mut proto_buf).await?;
        client_stream.write_all(b"RFB 003.008\n").await?;
        client_stream.flush().await?;

        // 2. Auth: none
        let _sec_count = client_stream.read_u8().await?;
        let _sec_type = client_stream.read_u8().await?;
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;

        // Auth result
        let result = client_stream.read_u32().await?;
        assert_eq!(result, 0);

        // 3. ClientInit (shared=1)
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;

        // 4. ServerInit
        let init_w = client_stream.read_u16().await?;
        let init_h = client_stream.read_u16().await?;
        assert_eq!((init_w, init_h), (1920, 1080));
        let mut pixel_format = [0u8; 16];
        client_stream.read_exact(&mut pixel_format).await?;
        let name_len = client_stream.read_u32().await? as usize;
        let mut name_buf = vec![0u8; name_len];
        client_stream.read_exact(&mut name_buf).await?;

        // 5. Send encodings including DesktopSize (-223), OrchardStreamCaps (-319), OrchardXorZstd (-320)
        let mut enc_msg = Vec::new();
        enc_msg.push(2u8); // SetEncodings
        enc_msg.push(0u8);
        enc_msg.extend_from_slice(&3u16.to_be_bytes());
        enc_msg.extend_from_slice(&(-223i32).to_be_bytes()); // DesktopSize
        enc_msg.extend_from_slice(&(-319i32).to_be_bytes()); // OrchardStreamCaps
        enc_msg.extend_from_slice(&(-320i32).to_be_bytes()); // OrchardXorZstd
        client_stream.write_all(&enc_msg).await?;
        client_stream.flush().await?;

        // 6. Test Host-to-Guest Clipboard Broadcast (ServerCutText, msg_type 3)
        handle.broadcast_clipboard("Test Host Clipboard Content".into());
        let clip_msg_type = client_stream.read_u8().await?;
        assert_eq!(clip_msg_type, 3, "Expected ServerCutText (3)");
        let mut pad = [0u8; 3];
        client_stream.read_exact(&mut pad).await?;
        let clip_len = client_stream.read_u32().await? as usize;
        let mut clip_buf = vec![0u8; clip_len];
        client_stream.read_exact(&mut clip_buf).await?;
        assert_eq!(
            String::from_utf8_lossy(&clip_buf),
            "Test Host Clipboard Content"
        );

        // 7. Test OrchardWireControl DisplayList broadcast
        let displays = vec![
            WireDisplayInfo {
                id: 1,
                name: "Display 1".into(),
                width: 1920,
                height: 1080,
                is_primary: true,
            },
            WireDisplayInfo {
                id: 2,
                name: "Display 2".into(),
                width: 2560,
                height: 1440,
                is_primary: false,
            },
        ];
        handle.broadcast_control(OrchardWireControl::DisplayList {
            active_display_id: 1,
            displays: displays.clone(),
        });

        // Client receives msg_type 252 (OrchardWireControl)
        let ctrl_msg_type = client_stream.read_u8().await?;
        assert_eq!(ctrl_msg_type, 252, "Expected OrchardWireControl (252)");
        let ctrl_len = client_stream.read_u32().await? as usize;
        let mut ctrl_buf = vec![0u8; ctrl_len];
        client_stream.read_exact(&mut ctrl_buf).await?;
        let parsed_ctrl: OrchardWireControl = serde_json::from_slice(&ctrl_buf)?;
        match parsed_ctrl {
            OrchardWireControl::DisplayList {
                active_display_id,
                displays: list,
            } => {
                assert_eq!(active_display_id, 1);
                assert_eq!(list.len(), 2);
                assert_eq!(list[1].width, 2560);
            }
            other => panic!("Expected DisplayList, got {other:?}"),
        }

        // 8. Client sends SwitchDisplay (display_id: 2)
        let switch_cmd = OrchardWireControl::SwitchDisplay { display_id: 2 };
        let switch_json = serde_json::to_vec(&switch_cmd)?;
        let mut switch_msg = Vec::new();
        switch_msg.push(252u8);
        switch_msg.extend_from_slice(&(switch_json.len() as u32).to_be_bytes());
        switch_msg.extend_from_slice(&switch_json);
        client_stream.write_all(&switch_msg).await?;
        client_stream.flush().await?;

        // Server receives GuestEvent::SwitchDisplay
        let mut found_switch = false;
        while let Ok(event) =
            tokio::time::timeout(Duration::from_millis(500), guest_event_rx.recv()).await
        {
            if let Some(GuestEvent::SwitchDisplay { display_id, .. }) = event {
                assert_eq!(display_id, 2);
                found_switch = true;
                break;
            }
        }
        assert!(found_switch, "Server must emit GuestEvent::SwitchDisplay");

        // 9. Host emits frame with new display resolution (2560x1440)
        let frame2 = ServerFrame {
            width: 2560,
            height: 1440,
            rgba: vec![42u8; 2560 * 1440 * 4],
            dirty_rects: vec![ServerRect {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
            }],
            cursor_pos: None,
        };
        frame_tx.send(frame2)?;

        // Client receives FramebufferUpdate containing DesktopSize pseudo-rectangle (-223)
        let fbu_type = client_stream.read_u8().await?;
        assert_eq!(fbu_type, 0, "Expected FramebufferUpdate (0)");
        let _pad = client_stream.read_u8().await?;
        let rect_count = client_stream.read_u16().await?;
        assert!(rect_count >= 1, "Must contain at least 1 rect");

        let mut found_desktop_size = false;
        let mut decoder = FrameDecoder::new(1920, 1080);
        for _ in 0..rect_count {
            let rx = client_stream.read_u16().await?;
            let ry = client_stream.read_u16().await?;
            let rw = client_stream.read_u16().await?;
            let rh = client_stream.read_u16().await?;
            let encoding = client_stream.read_i32().await?;
            if encoding == -223 {
                assert_eq!(rw, 2560);
                assert_eq!(rh, 1440);
                found_desktop_size = true;
            } else {
                let _ = decoder
                    .decode_rect(&mut client_stream, rx, ry, rw, rh, encoding)
                    .await?;
            }
        }
        assert!(
            found_desktop_size,
            "Server must emit DesktopSize (-223) on display switch"
        );

        handle.stop();
        Ok(())
    }

    /// E2E TEST 10: DisplayList Caching on Late Connect / Handshake Race & View-Only Guard.
    /// Verifies:
    /// 1. broadcast_control(DisplayList) called BEFORE client connects is cached and delivered
    ///    immediately upon SetEncodings (-320).
    /// 2. View-only guest sending SwitchDisplay is blocked and does NOT emit GuestEvent::SwitchDisplay.
    /// 3. Non-view-only guest sending SwitchDisplay is permitted and forwarded.
    #[tokio::test]
    async fn test_e2e_display_list_cached_on_handshake_and_view_only_guard(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (frame_tx, _) = broadcast::channel(16);
        let (guest_event_tx, mut guest_event_rx) = mpsc::channel(16);

        let config = HostConfig {
            bind_addr: "127.0.0.1".to_string(),
            port: 5970,
            auth_mode: HostAuthMode::None,
            name: "OrchardPane-E2E-Cache".to_string(),
            width: 1920,
            height: 1080,
            default_view_only: true, // guest starts as view-only
        };

        let handle = start_rfb_server(config, frame_tx, guest_event_tx).await?;
        let port = handle.bound_port;

        // 1. Broadcast DisplayList BEFORE any client connects
        let initial_displays = vec![WireDisplayInfo {
            id: 42,
            name: "UltraWide-42".into(),
            width: 3440,
            height: 1440,
            is_primary: true,
        }];
        handle.broadcast_control(OrchardWireControl::DisplayList {
            active_display_id: 42,
            displays: initial_displays.clone(),
        });

        // 2. Client connects
        let mut client_stream = TcpStream::connect(("127.0.0.1", port)).await?;

        // RFB 3.8 Handshake
        let mut banner = [0u8; 12];
        client_stream.read_exact(&mut banner).await?;
        assert_eq!(&banner, b"RFB 003.008\n");
        client_stream.write_all(b"RFB 003.008\n").await?;
        client_stream.flush().await?;

        // Security None
        let sec_count = client_stream.read_u8().await?;
        assert_eq!(sec_count, 1);
        let sec_type = client_stream.read_u8().await?;
        assert_eq!(sec_type, 1);
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;
        let sec_res = client_stream.read_u32().await?;
        assert_eq!(sec_res, 0);

        // ClientInit & ServerInit
        client_stream.write_u8(1).await?;
        client_stream.flush().await?;
        let _w = client_stream.read_u16().await?;
        let _h = client_stream.read_u16().await?;
        let mut pf = [0u8; 16];
        client_stream.read_exact(&mut pf).await?;
        let name_len = client_stream.read_u32().await? as usize;
        let mut name_buf = vec![0u8; name_len];
        client_stream.read_exact(&mut name_buf).await?;

        // 3. Client sends SetEncodings with OrchardStream (-320)
        let mut enc_msg = Vec::new();
        enc_msg.push(2u8); // SetEncodings
        enc_msg.push(0u8); // padding
        enc_msg.extend_from_slice(&1u16.to_be_bytes()); // 1 encoding
        enc_msg.extend_from_slice(&(-320i32).to_be_bytes()); // OrchardStream
        client_stream.write_all(&enc_msg).await?;
        client_stream.flush().await?;

        // 4. Client must immediately receive cached DisplayList
        let ctrl_type =
            tokio::time::timeout(Duration::from_millis(500), client_stream.read_u8()).await??;
        assert_eq!(ctrl_type, 252, "Expected OrchardWireControl (252)");
        let ctrl_len = client_stream.read_u32().await? as usize;
        let mut ctrl_buf = vec![0u8; ctrl_len];
        client_stream.read_exact(&mut ctrl_buf).await?;
        let received_ctrl: OrchardWireControl = serde_json::from_slice(&ctrl_buf)?;
        match received_ctrl {
            OrchardWireControl::DisplayList {
                active_display_id,
                displays,
            } => {
                assert_eq!(active_display_id, 42);
                assert_eq!(displays.len(), 1);
                assert_eq!(displays[0].name, "UltraWide-42");
            }
            other => panic!("Expected cached DisplayList, got: {other:?}"),
        }

        // 5. Drain guest_event_rx of ClientConnected event
        let connected_ev = guest_event_rx.recv().await;
        let guest_id = match connected_ev {
            Some(GuestEvent::ClientConnected { guest_id, .. }) => guest_id,
            other => panic!("Expected ClientConnected event, got {other:?}"),
        };

        // 6. As view-only guest, attempt SwitchDisplay -> must be blocked
        let switch_cmd = OrchardWireControl::SwitchDisplay { display_id: 99 };
        let switch_json = serde_json::to_vec(&switch_cmd)?;
        let mut switch_msg = Vec::new();
        switch_msg.push(252u8);
        switch_msg.extend_from_slice(&(switch_json.len() as u32).to_be_bytes());
        switch_msg.extend_from_slice(&switch_json);
        client_stream.write_all(&switch_msg).await?;
        client_stream.flush().await?;

        let blocked_switch =
            tokio::time::timeout(Duration::from_millis(200), guest_event_rx.recv()).await;
        assert!(
            blocked_switch.is_err(),
            "View-only guest must NOT be able to switch display"
        );

        // 7. Grant control (view_only = false) and retry SwitchDisplay -> must succeed
        {
            let mut guests = handle.guests.lock().await;
            if let Some(g) = guests.get_mut(&guest_id) {
                g.view_only = false;
            }
        }

        client_stream.write_all(&switch_msg).await?;
        client_stream.flush().await?;

        let allowed_switch =
            tokio::time::timeout(Duration::from_millis(500), guest_event_rx.recv()).await?;
        match allowed_switch {
            Some(GuestEvent::SwitchDisplay { display_id, .. }) => {
                assert_eq!(display_id, 99);
            }
            other => panic!("Expected GuestEvent::SwitchDisplay, got {other:?}"),
        }

        handle.stop();
        Ok(())
    }
}
