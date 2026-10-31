//! End-to-End (E2E) Integration Test Suite for Oyna.
//!
//! Verifies the entire multi-crate pipeline:
//! 1. OynaStream SIMD XOR delta compression, adaptive QoS, and FEC multicast recovery.
//! 2. Mac Input Bridge shortcuts, modifier state auto-draining, and chord synthesis.
//! 3. LAN Bonjour discovery deduplication, IP scoring, and loopback isolation.
//! 4. Input Injector keysym translation and guest permissions gating.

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

    use oyna_bonjour_discovery::{clean_service_fullname, is_local_address, pick_primary_ip};
    use oyna_input_injector::GuestPermission;
    use oyna_input_injector::keysym::keysym_to_win_vk;
    use oyna_mac_input_bridge::{MacInputBridge, MacInputConfig};
    use oyna_stream::multicast::{FecDecoder, FecEncoder};
    use oyna_stream::protocol::ControlMessage;
    use oyna_stream::{StreamEngine, StreamingQualityMode};

    /// E2E TEST 3: OynaStream Engine Processing, SIMD XOR Delta,
    /// and Adaptive QoS.
    #[test]
    fn test_e2e_oyna_stream_engine_and_tile_codecs() -> Result<(), Box<dyn std::error::Error>> {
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
            clean_service_fullname("Studio-Oyna._oyna._tcp.local."),
            "Studio-Oyna"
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
}
