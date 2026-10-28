use super::audio::AudioNegotiation;
use super::audio::UdpAudio;
use super::audio::audio_control_value;
use super::audio::host_lists_opus;
use super::audio::opus_frame_message;
use super::metrics::MetricsHandle;
use super::metrics::StreamMetricsSnapshot;
use super::metrics::StreamMetricsState;
use super::metrics::TimingSample;
use super::session::LEGACY_PAIRING_REQUIRED_PREFIX;
use super::session::UplinkNacks;
use super::session::legacy_pairing_required_message;
use super::wire::PeerRead;
use super::wire::handle_metrics_packet;
use super::wire::hello_packet;
use super::wire::key_packet;
use super::wire::mouse_packet;
use super::wire::packet;
use super::wire::parse_ack;
use super::wire::read_packet_bounded;
use super::wire::read_u32;
use super::wire::read_u64;
use super::wire::send_udp_punch;
use super::*;
use orchardpane_transport::AUDIO_ENCODING_OPUS;
use orchardpane_transport::AudioDatagram;
use orchardpane_transport::AudioFrame;
use orchardpane_transport::HELLO_ACK_UPLINK_OFFSET;
use orchardpane_transport::Receiver;
use orchardpane_transport::ReleasedAudio;
use orchardpane_transport::SESSION_KEYS;
use orchardpane_transport::SESSION_NONCE_LEN;
use orchardpane_transport::UPLINK_NACK;
use orchardpane_transport::codec;
use orchardpane_transport::encode_nack;
use orchardpane_transport::latency::Stage;
use orchardpane_transport::opv1;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;

#[test]
fn legacy_pairing_error_has_the_machine_readable_prefix() {
    let message = legacy_pairing_required_message("192.0.2.5:5901");
    assert!(message.starts_with(LEGACY_PAIRING_REQUIRED_PREFIX));
    assert_eq!(LEGACY_PAIRING_REQUIRED_PREFIX, "legacy_pairing_required:");
    assert!(message.contains("192.0.2.5:5901"));
}

#[test]
fn opus_is_requested_only_when_both_sides_support_it() {
    assert_eq!(audio_control_value(false, true, true), AUDIO_OFF);
    assert_eq!(audio_control_value(true, true, true), AUDIO_OPUS);
    assert_eq!(
        audio_control_value(true, false, true),
        AUDIO_PCM,
        "no WebCodecs Opus"
    );
    assert_eq!(
        audio_control_value(true, true, false),
        AUDIO_PCM,
        "PCM-only host"
    );

    assert!(host_lists_opus(
        br#"{"version":1,"audioCodecs":["pcm","opus"]}"#
    ));
    assert!(!host_lists_opus(br#"{"version":1,"audioCodecs":["pcm"]}"#));
    assert!(
        !host_lists_opus(br#"{"version":1,"audio":true}"#),
        "older host"
    );
    assert!(!host_lists_opus(br#"{"audioCodecs":"opus"}"#));
    assert!(!host_lists_opus(b"not json"));
}

#[test]
fn negotiation_sends_each_value_once_and_upgrades_after_capabilities() {
    let mut state = AudioNegotiation {
        enabled: true,
        client_opus: true,
        ..AudioNegotiation::default()
    };
    // Before capabilities arrive the host is assumed PCM-only.
    assert_eq!(state.pending(), Some(AUDIO_PCM));
    assert_eq!(state.pending(), None);
    state.host_opus = true;
    assert_eq!(state.pending(), Some(AUDIO_OPUS));
    state.enabled = false;
    assert_eq!(state.pending(), Some(AUDIO_OFF));
}

#[test]
fn released_opus_frames_carry_pts_loss_and_format() {
    let released = ReleasedAudio {
        frame: AudioFrame {
            sequence: 7,
            pts_us: 0x0102_0304_0506_0708,
            data: vec![0xFC, 1, 2],
        },
        lost_before: 3,
    };
    let message = opus_frame_message(&released, 48_000, 2);
    assert_eq!(&message[..4], &[OPUS_FRAME_MESSAGE_KIND, 2, 0, 0]);
    assert_eq!(read_u64(&message, 4), Some(0x0102_0304_0506_0708));
    assert_eq!(read_u32(&message, 12), Some(3));
    assert_eq!(read_u32(&message, 16), Some(48_000));
    assert_eq!(&message[OPUS_FRAME_HEADER..], &[0xFC, 1, 2]);
}

#[test]
fn udp_audio_releases_frames_in_sequence_order() {
    let now = Instant::now();
    let datagram = |sequence: u32| AudioDatagram {
        encoding: AUDIO_ENCODING_OPUS,
        channels: 2,
        sample_rate: 48_000,
        frame_duration_us: 20_000,
        frames: vec![AudioFrame {
            sequence,
            pts_us: u64::from(sequence) * 20_000,
            data: vec![0xFC, u8::try_from(sequence).expect("small")],
        }],
    };
    let mut audio = UdpAudio::default();
    audio.push(&datagram(0), now);
    assert_eq!(audio.messages(now).len(), 1);
    // Sequence 2 waits for 1.
    audio.push(&datagram(2), now);
    assert_eq!(audio.messages(now), Vec::<Vec<u8>>::new());
    audio.push(&datagram(1), now);
    let released = audio.messages(now);
    assert_eq!(released.len(), 2);
    assert_eq!(read_u64(&released[0], 4), Some(20_000));
    assert_eq!(read_u64(&released[1], 4), Some(40_000));
    // Other encodings never reach the webview.
    let mut pcm = datagram(3);
    pcm.encoding = 1;
    audio.push(&pcm, now);
    assert_eq!(audio.messages(now), Vec::<Vec<u8>>::new());
}

#[test]
fn hello_matches_the_wire_format() {
    let packet = hello_packet(1920, 1080, 60, 20_000, 2, 72, 1, None, 0, None);
    assert_eq!(packet.get(0..4), Some(&opv1::MAGIC[..]));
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
fn hello_advertises_the_udp_endpoint() {
    let packet = hello_packet(
        1920,
        1080,
        60,
        20_000,
        2,
        72,
        1,
        Some(42000),
        0x1234_5678,
        None,
    );
    assert_eq!(packet.len(), 37);
    assert_eq!(packet[19], HELLO_FLAG_MATCH_REFRESH | HELLO_FLAG_UDP);
    assert_eq!(u16::from_be_bytes([packet[31], packet[32]]), 42000);
    assert_eq!(
        u32::from_be_bytes([packet[33], packet[34], packet[35], packet[36]]),
        0x1234_5678
    );
}

#[test]
fn hello_appends_the_codec_mask_as_the_final_byte() {
    let plain = hello_packet(1920, 1080, 60, 20_000, 3, 72, 1, None, 0, Some(0b111));
    assert_eq!(plain.len(), 32);
    assert_eq!(plain[18], 3);
    assert_eq!(plain[31], 0b111);
    let udp = hello_packet(
        1920,
        1080,
        60,
        20_000,
        3,
        72,
        1,
        Some(42000),
        7,
        Some(0b101),
    );
    assert_eq!(udp.len(), 38);
    assert_eq!(udp[37], 0b101);
    // The host reads the mask from the same offsets the client writes.
    assert_eq!(codec::mask_from_hello(&plain[16..], false), Some(0b111));
    assert_eq!(codec::mask_from_hello(&udp[16..], true), Some(0b101));
}

#[test]
fn mac_ack_reports_video_pixel_pointer_space() {
    let mut payload = vec![0, 1];
    payload.extend_from_slice(&1280u16.to_be_bytes());
    payload.extend_from_slice(&720u16.to_be_bytes());
    payload.extend_from_slice(&60u16.to_be_bytes());
    payload.extend_from_slice(&2u32.to_be_bytes());
    payload.extend_from_slice(&2560.0f32.to_be_bytes());
    payload.extend_from_slice(&1440.0f32.to_be_bytes());
    payload.push(0); // TCP
    payload.push(0); // macOS input space: video pixels
    let parsed = parse_ack(&payload).expect("ack should parse");
    assert!(!parsed.info.pointer_in_points);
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
    payload.push(1); // UDP accepted
    payload.push(1); // Windows input space: desktop points
    payload.extend_from_slice(&42000u16.to_be_bytes());

    let parsed = parse_ack(&payload).expect("ack should parse");
    assert!(parsed.udp);
    assert_eq!(parsed.udp_source_port, 42000);
    let info = parsed.info;
    assert_eq!(info.width, 1920);
    assert_eq!(info.height, 1080);
    assert_eq!(info.fps, 60);
    assert_eq!(info.display_id, 7);
    assert_eq!(info.point_width, 1920.0);
    assert_eq!(info.point_height, 1080.0);
    assert!(info.pointer_in_points, "Windows replies use desktop points");
    assert_eq!(info.codec, "hevc");
    assert_eq!(info.transport, "udp");
}

#[test]
fn ack_source_port_is_optional_and_ignored_for_tcp() {
    let mut payload = vec![0u8; 24];
    payload[1] = 1;
    payload[2..4].copy_from_slice(&1280u16.to_be_bytes());
    payload[4..6].copy_from_slice(&720u16.to_be_bytes());
    payload[6..8].copy_from_slice(&60u16.to_be_bytes());
    payload[20] = 0;
    payload[22..24].copy_from_slice(&42000u16.to_be_bytes());
    let parsed = parse_ack(&payload).expect("legacy ACK");
    assert!(!parsed.udp);
    assert_eq!(parsed.udp_source_port, 0);

    payload.truncate(22);
    payload[20] = 1;
    let parsed = parse_ack(&payload).expect("ACK without source port");
    assert!(parsed.udp);
    assert_eq!(parsed.udp_source_port, 0);
}

fn udp_ack(source_port: u16) -> Vec<u8> {
    let mut payload = vec![0u8; 24];
    payload[1] = 1;
    payload[2..4].copy_from_slice(&1280u16.to_be_bytes());
    payload[4..6].copy_from_slice(&720u16.to_be_bytes());
    payload[6..8].copy_from_slice(&60u16.to_be_bytes());
    payload[20] = 1;
    payload[22..24].copy_from_slice(&source_port.to_be_bytes());
    payload
}

#[test]
fn ack_parses_the_session_key_nonce() {
    let mut payload = vec![0u8; 20];
    payload[1] = 1;
    payload.extend_from_slice(&[1, 1, 0x9C, 0x40]); // udp, pointer points, port 40000
    payload.push(UPLINK_NACK | SESSION_KEYS);
    let nonce = [9u8; SESSION_NONCE_LEN];
    let mut full = payload.clone();
    full.extend_from_slice(&nonce);
    assert_eq!(
        parse_ack(&full).expect("session ack").session_nonce,
        Some(nonce)
    );
    // The flag without the nonce is malformed, not a silent downgrade.
    assert!(parse_ack(&payload).is_err());
    // A flag-free ACK from an older host has no nonce.
    let mut legacy = vec![0u8; 20];
    legacy[1] = 1;
    legacy.extend_from_slice(&[1, 1, 0x9C, 0x40, UPLINK_NACK]);
    assert_eq!(parse_ack(&legacy).expect("legacy ack").session_nonce, None);
}

#[test]
fn ack_parses_the_uplink_nack_flag() {
    // Older hosts send 24 bytes: NACKs stay on TCP.
    let mut payload = udp_ack(42000);
    assert!(!parse_ack(&payload).expect("legacy ACK").uplink_nack);

    payload.push(UPLINK_NACK);
    assert_eq!(HELLO_ACK_UPLINK_OFFSET, 24);
    assert!(parse_ack(&payload).expect("uplink ACK").uplink_nack);

    // Unknown flag bits alone do not enable it.
    payload[HELLO_ACK_UPLINK_OFFSET] = 0xFC; // bit 1 is now SESSION_KEYS
    assert!(!parse_ack(&payload).expect("other flags").uplink_nack);

    // Without a sender port there is nowhere to send it.
    let mut no_port = udp_ack(0);
    no_port.push(UPLINK_NACK);
    assert!(!parse_ack(&no_port).expect("no port").uplink_nack);

    // TCP video never uses the uplink.
    payload[HELLO_ACK_UPLINK_OFFSET] = UPLINK_NACK;
    payload[20] = 0;
    assert!(!parse_ack(&payload).expect("TCP ACK").uplink_nack);
}

#[tokio::test]
async fn uplink_sends_each_sealed_nack_twice_from_the_media_socket() {
    let token = [7u8; 32];
    let host = UdpSocket::bind(("127.0.0.1", 0)).await.expect("host");
    let media = UdpSocket::bind(("127.0.0.1", 0)).await.expect("media");
    let mut receiver = Receiver::with_token(21, &token).expect("receiver");
    let mut uplink = UplinkNacks::new(host.local_addr().expect("host address"));
    let request = orchardpane_transport::NackRequest::whole_frame(5, 0);
    let encoded = encode_nack(&request).expect("encode");

    let start = Instant::now();
    assert!(uplink.send(&media, &mut receiver, &encoded, start).await);
    uplink.flush(&media, start).await;
    assert_eq!(uplink.resends.len(), 1, "second copy waits");
    uplink.flush(&media, start + UPLINK_RESEND_DELAY).await;
    assert!(uplink.resends.is_empty());

    let mut opener = orchardpane_transport::UplinkOpener::from_token(21, &token).expect("opener");
    let media_port = media.local_addr().expect("media address").port();
    let mut buffer = [0u8; UDP_RECEIVE_BUFFER];
    let mut copies = Vec::new();
    for _ in 0..2 {
        let (length, source) =
            tokio::time::timeout(Duration::from_secs(1), host.recv_from(&mut buffer))
                .await
                .expect("uplink timeout")
                .expect("uplink datagram");
        assert_eq!(source.port(), media_port);
        copies.push(buffer[..length].to_vec());
    }
    assert_eq!(copies[0], copies[1]);
    let nack = opener.open(&copies[0], start).expect("sealed NACK");
    assert_eq!(nack.frame_id, 5);
    assert!(opener.open(&copies[1], start).is_err(), "copy is a replay");

    // An unpaired receiver never seals: the caller falls back to TCP.
    let mut plain = Receiver::new(21);
    assert!(!uplink.send(&media, &mut plain, &encoded, start).await);
    assert!(uplink.resends.is_empty());
}

#[test]
fn ack_reports_busy_and_short_payloads() {
    let mut busy = vec![1u8; 20];
    busy[0] = 1;
    assert!(parse_ack(&busy).is_err());
    assert!(parse_ack(&[0u8; 19]).is_err());
}

#[tokio::test]
async fn udp_punch_uses_the_media_socket() {
    let receiver = UdpSocket::bind(("127.0.0.1", 0)).await.expect("receiver");
    let target = receiver.local_addr().expect("receiver address");
    let media = UdpSocket::bind(("127.0.0.1", 0)).await.expect("media");
    send_udp_punch(&media, target).await.expect("punch");
    let mut buffer = [1u8; 8];
    let (length, source) =
        tokio::time::timeout(Duration::from_secs(1), receiver.recv_from(&mut buffer))
            .await
            .expect("punch timeout")
            .expect("punch datagram");
    assert_eq!(length, 1);
    assert_eq!(buffer[0], 0);
    assert_eq!(
        source.port(),
        media.local_addr().expect("media address").port()
    );
}

#[test]
fn metrics_expose_p95_latency_and_loss() {
    let mut state = StreamMetricsState {
        best_rtt_us: 1_000,
        ..StreamMetricsState::default()
    };
    for index in 1..=100u64 {
        state.compute(
            TimingSample {
                pts_us: u32::try_from(index).expect("pts"),
                capture_host_us: 0,
                send_host_us: index * 1_000,
                host_stages: None,
            },
            index * 1_000 + 2_000,
        );
        state.record_receiver_report(1_000, u32::try_from(index % 5).expect("loss"));
    }
    state.record_pong(0, 1_000, 1_000, 4_000);
    let snapshot = state.snapshot();
    assert_eq!(snapshot.transit_ms, 2.0);
    assert_eq!(snapshot.rtt_ms, 4.0);
    assert_eq!(snapshot.rtt_p95_ms, 4.0);
    assert!(snapshot.capture_age_p95_ms >= 95.0);
    assert!(snapshot.packet_loss_pct > 0.0);
    assert!(snapshot.packet_loss_p95_pct > 0.0);
}

#[test]
fn metrics_serialize_the_camel_case_contract() {
    let json = serde_json::to_value(StreamMetricsSnapshot::default()).expect("serialize");
    for key in [
        "rttMs",
        "encodeMs",
        "transitMs",
        "captureAgeMs",
        "rttP95Ms",
        "encodeP95Ms",
        "transitP95Ms",
        "captureAgeP95Ms",
        "packetLossPct",
        "packetLossP95Pct",
        "stages",
        "windowMs",
    ] {
        assert!(json.get(key).is_some(), "missing {key} in {json}");
    }
}

#[test]
fn timing_packet_lengths_parse_compatibly() {
    fn payload(length: usize) -> Vec<u8> {
        let mut payload = vec![0u8; 80];
        payload[0..4].copy_from_slice(&7u32.to_be_bytes());
        payload[4..12].copy_from_slice(&1_000u64.to_be_bytes());
        payload[12..20].copy_from_slice(&9_000u64.to_be_bytes());
        payload[20..24].copy_from_slice(&8_000u32.to_be_bytes());
        payload[24..28].copy_from_slice(&900u32.to_be_bytes());
        payload[28..32].copy_from_slice(&3_500u32.to_be_bytes());
        payload[32..36].copy_from_slice(&120u32.to_be_bytes());
        let windows = [
            [1_000u32, 1_100, 1_200],
            [4_000, 4_300, 4_400],
            [200, 220, 240],
        ];
        for (stage, values) in windows.iter().enumerate() {
            let base = 40 + stage * 12;
            for (index, value) in values.iter().enumerate() {
                let start = base + index * 4;
                payload[start..start + 4].copy_from_slice(&value.to_be_bytes());
            }
        }
        payload[76..80].copy_from_slice(&58u32.to_be_bytes());
        payload.truncate(length);
        payload
    }

    let metrics: MetricsHandle = Arc::new(StdMutex::new(StreamMetricsState::default()));
    assert!(!handle_metrics_packet(&metrics, TYPE_TIMING, &payload(23)));
    assert!(
        metrics.lock().expect("metrics").pending.is_empty(),
        "a short payload must be ignored, not half-parsed"
    );

    assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(24)));
    {
        let state = metrics.lock().expect("metrics");
        let sample = state.pending.get(&7).expect("legacy sample");
        assert_eq!(sample.host_stages, None);
        assert_eq!(state.host_window.stage(Stage::Capture).samples, 0);
    }

    assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(40)));
    {
        let state = metrics.lock().expect("metrics");
        let sample = state.pending.get(&7).expect("stage sample");
        assert_eq!(sample.host_stages, Some([900, 3_500, 120]));
        assert_eq!(
            state.host_window.stage(Stage::Capture).samples,
            0,
            "a 40-byte payload carries no window"
        );
    }

    assert!(handle_metrics_packet(&metrics, TYPE_TIMING, &payload(80)));
    let state = metrics.lock().expect("metrics");
    let capture = state.host_window.stage(Stage::Capture);
    assert_eq!(
        (capture.p50_us, capture.p95_us, capture.p99_us),
        (1_000, 1_100, 1_200)
    );
    assert_eq!(capture.samples, 58);
    let encode = state.host_window.stage(Stage::Encode);
    assert_eq!((encode.p50_us, encode.p95_us), (4_000, 4_300));
    assert_eq!(state.host_window.stage(Stage::Send).p99_us, 240);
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

#[tokio::test]
async fn peer_read_times_out_instead_of_blocking_forever() {
    // A half-open connection delivers no bytes at all; the read must end.
    let (mut reader, _writer) = tokio::io::duplex(64);
    let cancel = CancellationToken::new();
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        read_packet_bounded(&mut reader, &cancel, Duration::from_millis(50)),
    )
    .await
    .expect("a silent peer must hit the idle deadline");
    assert!(matches!(result, Ok(PeerRead::Idle)), "{result:?}");
}

#[tokio::test]
async fn peer_read_is_interrupted_by_cancellation() {
    let (mut reader, _writer) = tokio::io::duplex(64);
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        token.cancel();
    });
    let result = tokio::time::timeout(
        Duration::from_secs(1),
        read_packet_bounded(&mut reader, &cancel, Duration::from_secs(30)),
    )
    .await
    .expect("cancellation must interrupt an idle read");
    assert!(matches!(result, Ok(PeerRead::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn peer_read_returns_a_complete_packet() {
    let (mut reader, mut writer) = tokio::io::duplex(256);
    writer
        .write_all(&packet(TYPE_PONG, 0, &[1, 2, 3]))
        .await
        .expect("write packet");
    let result = read_packet_bounded(
        &mut reader,
        &CancellationToken::new(),
        Duration::from_secs(1),
    )
    .await
    .expect("read packet");
    assert!(
        matches!(&result, PeerRead::Packet(TYPE_PONG, payload, _) if payload == &[1, 2, 3]),
        "expected a complete PONG packet, got {result:?}"
    );
}

#[tokio::test]
async fn connection_shutdown_cancels_joins_and_aborts() {
    let (tx, _rx) = mpsc::channel::<Vec<u8>>(1);
    let cancel = CancellationToken::new();
    let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&observed);
    let token = cancel.clone();
    let reader = tokio::spawn(async move {
        token.cancelled().await;
        flag.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    // A task that ignores cancellation must be aborted, not awaited forever.
    let stubborn = tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(600)).await;
    });
    let connection = Connection {
        tx,
        audio: Arc::new(StdMutex::new(AudioNegotiation::default())),
        metrics: Arc::new(StdMutex::new(StreamMetricsState::default())),
        cancel,
        tasks: vec![reader, stubborn],
    };
    tokio::time::timeout(Duration::from_secs(2), connection.shutdown())
        .await
        .expect("shutdown must bound how long a stubborn task delays teardown");
    assert!(
        observed.load(std::sync::atomic::Ordering::SeqCst),
        "stream tasks must observe cancellation"
    );
}
