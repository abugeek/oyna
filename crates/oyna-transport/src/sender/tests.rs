#![expect(
    clippy::indexing_slicing,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
#![expect(
    clippy::cast_possible_truncation,
    reason = "tests index fixed-size packet fixtures and use small literal casts"
)]
use super::queue::PopTimeout;
use super::*;
use crate::crypto::MediaCipher;
use crate::packet::{HEADER_SIZE, PacketHeader, PacketType};
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

#[test]
fn input_arrival_wakes_the_consumer_and_keeps_the_newest_batches_in_order() {
    use std::task::{Context, Poll, Wake, Waker};

    struct Signal(AtomicUsize);
    impl Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    let inbox = InputInbox::new(2);
    let signal = Arc::new(Signal(AtomicUsize::new(0)));
    let waker = Waker::from(Arc::clone(&signal));
    let mut cx = Context::from_waker(&waker);
    let mut waiting = std::pin::pin!(inbox.receive());
    assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Pending);
    for byte in 1..=3 {
        inbox.push(vec![byte]);
    }
    assert_eq!(signal.0.load(Ordering::Relaxed), 1);
    assert_eq!(waiting.as_mut().poll(&mut cx), Poll::Ready(Some(vec![2])));
    assert_eq!(
        std::pin::pin!(inbox.receive()).poll(&mut cx),
        Poll::Ready(Some(vec![3]))
    );
    assert_eq!(inbox.pop(), None);
}

#[test]
fn sends_a_frame_as_udp_datagrams() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 77,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 8,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: false,
    })
    .unwrap();

    let frame_id = sender
        .send_frame(&(0..37).collect::<Vec<u8>>(), 1234, false)
        .unwrap();
    let received = receive_media(&sink, 7);
    assert_eq!(received.len(), 7);
    for packet in &received {
        let (header, _) = PacketHeader::parse(packet).unwrap();
        assert_eq!(header.session_id, 77);
        assert_eq!(header.frame_id, frame_id);
        assert_eq!(header.frame_size, 37);
    }
    // The sender thread bumps its counters just after `send` returns, so
    // the last datagram can be read here before its increment lands.
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut stats = sender.stats();
    while stats.packets_sent < 7 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
        stats = sender.stats();
    }
    assert_eq!(stats.frames_sent, 1);
    assert_eq!(stats.packets_sent, 7);
    assert_eq!(stats.dropped_frames, 0);
    assert!(
        stats.dscp_marked || cfg!(windows),
        "unix stacks accept IP_TOS"
    );
}

/// Collects `count` media datagrams, skipping idle heartbeats.
fn receive_media(sink: &UdpSocket, count: usize) -> Vec<Vec<u8>> {
    let mut received = Vec::new();
    let mut buffer = [0u8; 256];
    for _ in 0..64 {
        let Ok((length, _)) = sink.recv_from(&mut buffer) else {
            break;
        };
        let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
        if header.packet_type.is_media() {
            received.push(buffer[..length].to_vec());
        }
        if received.len() == count {
            break;
        }
    }
    received
}

#[test]
fn parity_follows_data_after_the_spread_and_keyframes_get_more() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 5,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 8,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: false,
    })
    .unwrap();

    // 37 bytes = 5 fragments in groups of 4 + 1; a keyframe is boosted to
    // KEYFRAME_MIN_PARITY parity shards per group.
    sender
        .send_frame(&(0..37).collect::<Vec<u8>>(), 1, true)
        .unwrap();
    let expected = 5 + 2 * usize::from(KEYFRAME_MIN_PARITY);
    let started = Instant::now();
    let mut arrivals = Vec::new();
    let mut buffer = [0u8; 256];
    while arrivals.len() < expected {
        let (length, _) = sink.recv_from(&mut buffer).unwrap();
        let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
        if header.packet_type.is_media() {
            arrivals.push((header.packet_type, started.elapsed()));
        }
    }
    let first_parity = arrivals
        .iter()
        .position(|(kind, _)| *kind == crate::packet::PacketType::Parity)
        .unwrap();
    assert_eq!(first_parity, 5, "all data shards go out before any parity");
    assert!(
        arrivals[first_parity].1 >= PARITY_SPREAD.checked_sub(Duration::from_millis(1)).unwrap()
    );

    // The boost is per keyframe: the next inter-frame uses the base parity.
    sender.send_frame(&[1, 2, 3], 2, false).unwrap();
    let next = receive_media(&sink, 2);
    let kinds: Vec<_> = next
        .iter()
        .map(|packet| PacketHeader::parse(packet).unwrap().0)
        .map(|header| (header.packet_type, header.fec_parity_count))
        .collect();
    assert_eq!(
        kinds,
        vec![
            (crate::packet::PacketType::Video, 1),
            (crate::packet::PacketType::Parity, 1)
        ]
    );
}

#[test]
fn a_full_queue_waits_for_a_keyframe_and_a_keyframe_replaces_what_waits() {
    let queue = CommandQueue::new(2);
    let stats = SenderStats::default();
    let push = |frame_id: u32, keyframe| {
        let frame = Command::Frame {
            frame_id,
            pts_us: frame_id,
            keyframe,
            data: FrameData::Owned(vec![frame_id as u8]),
            input_seq: None,
        };
        queue.push_frame(frame, &stats)
    };
    let waiting = || {
        std::iter::from_fn(|| match queue.pop_timeout(Duration::ZERO) {
            PopTimeout::Command(Command::Frame { frame_id, .. }) => Some(frame_id),
            _ => None,
        })
        .collect::<Vec<_>>()
    };
    push(0, false).unwrap();
    push(1, false).unwrap();
    // Too slow: frames 0 to 2 go, and 3 cannot be decoded without them.
    assert!(matches!(push(2, false), Err(SenderError::QueueFull)));
    assert!(matches!(push(3, false), Err(SenderError::QueueFull)));
    assert_eq!(waiting(), Vec::<u32>::new());
    assert_eq!(stats.snapshot().dropped_frames, 4);

    push(4, true).unwrap();
    push(5, false).unwrap();
    assert_eq!(waiting(), vec![4, 5]);
    assert_eq!(stats.snapshot().dropped_frames, 4);

    push(6, false).unwrap();
    push(7, true).unwrap();
    assert_eq!(waiting(), vec![7]);
    assert_eq!(stats.snapshot().dropped_frames, 5);
}

unsafe extern "C" fn release_borrowed(context: *mut c_void) {
    // SAFETY: The test hands over one Arc strong reference per frame.
    let count = unsafe { Arc::from_raw(context.cast::<AtomicUsize>()) };
    count.fetch_add(1, Ordering::SeqCst);
}

#[test]
fn borrowed_frame_releases_once_on_eviction_and_close() {
    let released = Arc::new(AtomicUsize::new(0));
    let mut bytes = [1u8, 2, 3];
    let context = Arc::into_raw(Arc::clone(&released))
        .cast::<c_void>()
        .cast_mut();
    let stats = SenderStats::default();
    let queue = CommandQueue::new(1);
    queue
        .push_frame(
            Command::Frame {
                frame_id: 1,
                pts_us: 1,
                keyframe: false,
                data: FrameData::Borrowed(BorrowedFrame {
                    ptr: NonNull::new(bytes.as_mut_ptr()).unwrap(),
                    len: bytes.len(),
                    context,
                    release: release_borrowed,
                }),
                input_seq: None,
            },
            &stats,
        )
        .unwrap();
    queue
        .push_frame(
            Command::Frame {
                frame_id: 2,
                pts_us: 2,
                keyframe: false,
                data: FrameData::Owned(vec![4]),
                input_seq: None,
            },
            &stats,
        )
        .unwrap_err();
    assert_eq!(released.load(Ordering::SeqCst), 1);
    drop(queue);

    let mut bytes = [5u8, 6];
    let context = Arc::into_raw(Arc::clone(&released))
        .cast::<c_void>()
        .cast_mut();
    let queue = CommandQueue::new(1);
    queue
        .push_frame(
            Command::Frame {
                frame_id: 3,
                pts_us: 3,
                keyframe: false,
                data: FrameData::Borrowed(BorrowedFrame {
                    ptr: NonNull::new(bytes.as_mut_ptr()).unwrap(),
                    len: bytes.len(),
                    context,
                    release: release_borrowed,
                }),
                input_seq: None,
            },
            &stats,
        )
        .unwrap();
    queue.close();
    drop(queue);
    assert_eq!(released.load(Ordering::SeqCst), 2);
}

#[test]
fn sends_idle_heartbeats_without_frames() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 91,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 8,
        heartbeat_interval: Duration::from_millis(50),
        delay_gradient: false,
    })
    .unwrap();

    let mut buffer = [0u8; 128];
    for _ in 0..3 {
        let (length, _) = sink.recv_from(&mut buffer).unwrap();
        let (header, payload) = PacketHeader::parse(&buffer[..length]).unwrap();
        assert_eq!(header.packet_type, crate::packet::PacketType::Ping);
        assert_eq!(header.session_id, 91);
        assert_eq!(payload.len(), 8);
    }
    assert!(sender.stats().heartbeats_sent >= 3);
}

#[test]
fn reports_a_stable_nonzero_local_port_for_udp_punch() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 19,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 8,
        heartbeat_interval: SenderConfig::default_heartbeat_interval(),
        delay_gradient: false,
    })
    .unwrap();
    let port = sender.local_port();
    assert_ne!(port, 0);
    assert_eq!(sender.local_port(), port);
    // The same socket must remain able to send after a client punch. On
    // loopback the punch itself only proves the advertised port is live.
    let client = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    client
        .send_to(&[0u8], ("127.0.0.1", port))
        .expect("punch datagram");
    sender
        .send_frame(&[1, 2, 3], 7, true)
        .expect("frame after punch");
    let mut buffer = [0u8; 128];
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let _ = sink.recv_from(&mut buffer).expect("sender still emits");
}

#[test]
fn sends_sealed_audio_ahead_of_video_and_repairs_audio_nacks() {
    use crate::audio::{AUDIO_NACK_GROUP, AudioDatagram};
    let token = [9u8; 32];
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new_authenticated(
        SenderConfig {
            session_id: 21,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 8,
            max_datagram_size: SenderConfig::default_max_datagram_size(),
            heartbeat_interval: Duration::from_mins(1),
            delay_gradient: false,
        },
        &token,
    )
    .unwrap();
    let format = AudioFormat {
        sample_rate: 48_000,
        channels: 2,
        frame_duration_us: 20_000,
    };
    sender.set_audio_redundancy(1).unwrap();
    sender.send_audio(&[1; 200], 0, format).unwrap();
    sender.send_audio(&[2; 200], 20_000, format).unwrap();
    sender
        .nack(NackRequest {
            frame_id: 0,
            pts_us: 0,
            fec_group_id: AUDIO_NACK_GROUP,
            indices: vec![0],
        })
        .unwrap();

    let cipher = MediaCipher::from_token(&token).unwrap();
    let mut audio = Vec::new();
    let mut buffer = [0u8; 2048];
    while audio.len() < 3 {
        let (length, _) = sink.recv_from(&mut buffer).unwrap();
        assert!(
            PacketHeader::parse(&buffer[..length]).is_err()
                || buffer[5] & crate::crypto::AUTHENTICATED_FLAG != 0,
            "paired audio is never plaintext"
        );
        let (_, plain) = cipher.open(21, &buffer[..length]).unwrap();
        let (header, payload) = PacketHeader::parse(&plain).unwrap();
        if header.packet_type == PacketType::Audio {
            audio.push((
                header.is_retransmit(),
                AudioDatagram::from_packet(&header, payload).unwrap(),
            ));
        }
    }
    let sequences: Vec<Vec<u32>> = audio
        .iter()
        .map(|(_, datagram)| datagram.frames.iter().map(|f| f.sequence).collect())
        .collect();
    assert_eq!(sequences, vec![vec![0], vec![1, 0], vec![0]]);
    assert!(!audio[0].0 && !audio[1].0 && audio[2].0);
    let stats = sender.stats();
    assert_eq!(stats.audio_sent, 2);
    assert_eq!(stats.audio_retransmits, 1);
    assert!(sender.send_audio(&[], 0, format).is_err());
}

#[test]
fn authenticated_sender_answers_sealed_udp_nacks_once() {
    let token = [5u8; 32];
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let sender = ThreadedSender::new_authenticated(
        SenderConfig {
            session_id: 33,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + AUTH_OVERHEAD + 8,
            heartbeat_interval: Duration::from_mins(1),
            delay_gradient: false,
        },
        &token,
    )
    .unwrap();
    let host = ("127.0.0.1", sender.local_port());
    let downlink = MediaCipher::from_token(&token).unwrap();
    let frame_id = sender.send_frame(&[1, 2, 3], 9, false).unwrap();

    // Drain the original frame (one data shard, one parity shard).
    let retransmits = |sink: &UdpSocket| {
        let mut count = 0;
        let mut buffer = [0u8; 256];
        while let Ok((length, _)) = sink.recv_from(&mut buffer) {
            let (_, plain) = downlink.open(33, &buffer[..length]).unwrap();
            let (header, _) = PacketHeader::parse(&plain).unwrap();
            if header.packet_type.is_media() && header.is_retransmit() {
                count += 1;
            }
        }
        count
    };
    assert_eq!(retransmits(&sink), 0);

    // A plaintext NACK and the punch byte are ignored.
    let request = NackRequest {
        frame_id,
        pts_us: 9,
        fec_group_id: 0,
        indices: vec![0],
    };
    sink.send_to(&[0u8], host).unwrap();
    sink.send_to(&crate::control::encode_nack(&request).unwrap(), host)
        .unwrap();
    assert_eq!(retransmits(&sink), 0);

    // The sealed NACK is sent twice; only the first copy is answered.
    let mut sealer = crate::uplink::UplinkSealer::from_token(33, &token).unwrap();
    let datagram = sealer.seal_nack(&request).unwrap();
    sink.send_to(&datagram, host).unwrap();
    sink.send_to(&datagram, host).unwrap();
    assert_eq!(retransmits(&sink), 1);
    let stats = sender.stats();
    assert_eq!(stats.uplink_nacks, 1);
    // The 1-byte punch is a NAT probe and is ignored; the plaintext NACK and
    // the duplicate sealed copy are real uplink failures.
    assert_eq!(stats.uplink_rejected, 2);
    assert_eq!(stats.retransmits, 1);
}

#[test]
fn plaintext_sender_does_not_read_uplink_nacks() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 34,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 8,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: false,
    })
    .unwrap();
    assert!(sender.uplink.is_none());
}

#[test]
fn rejects_bad_config() {
    let peer = "127.0.0.1:9".parse().unwrap();
    assert!(
        ThreadedSender::new(SenderConfig {
            session_id: 1,
            peer,
            target_bitrate_bps: 0,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + 8,
            heartbeat_interval: SenderConfig::default_heartbeat_interval(),
            delay_gradient: false,
        })
        .is_err()
    );
}

/// Plan 10: the host's sender hands authenticated input datagrams to the host
/// loop, and a replayed copy is refused like a replayed NACK.
#[test]
fn authenticated_sender_surfaces_sealed_input_once() {
    let token = [9u8; 32];
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let sender = ThreadedSender::new_authenticated(
        SenderConfig {
            session_id: 44,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + AUTH_OVERHEAD + 64,
            heartbeat_interval: Duration::from_mins(1),
            delay_gradient: false,
        },
        &token,
    )
    .unwrap();
    let host = ("127.0.0.1", sender.local_port());

    let mut sealer = crate::uplink::UplinkSealer::from_token(44, &token).unwrap();
    let batch = [1u8, 0, 0, 0, 7, 0, 0, 2, 0x80, 0x01, 0x68, 0x01];
    let datagram = sealer.seal_input(&batch).unwrap();
    sink.send_to(&datagram, host).unwrap();
    sink.send_to(&datagram, host).unwrap();

    // The uplink thread is asynchronous; poll briefly.
    let mut received = Vec::new();
    for _ in 0..100 {
        if let Some(payload) = sender.poll_input() {
            received.push(payload);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(received, vec![batch.to_vec()], "one authenticated batch");
    // The duplicate is dropped by the replay window, never surfaced twice.
    std::thread::sleep(Duration::from_millis(50));
    assert!(sender.poll_input().is_none(), "a replay is not input");
    let stats = sender.stats();
    assert_eq!(stats.uplink_inputs, 1);
    assert_eq!(stats.uplink_nacks, 0);
    assert_eq!(
        stats.uplink_rejected, 1,
        "the replay is rejected, not applied"
    );
}

/// Plan 10 M2: the host answers input with a sealed OYN2 `InputAck` whose
/// payload is the highest contiguous sequence applied.
#[test]
fn sends_a_sealed_input_ack() {
    let token = [3u8; 32];
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new_authenticated(
        SenderConfig {
            session_id: 12,
            peer: sink.local_addr().unwrap(),
            target_bitrate_bps: 8_000_000,
            data_shards: 4,
            parity_shards: 1,
            queue_frames: 4,
            max_datagram_size: HEADER_SIZE + AUTH_OVERHEAD + 64,
            heartbeat_interval: Duration::from_mins(1),
            delay_gradient: false,
        },
        &token,
    )
    .unwrap();
    sender.input_ack(41).unwrap();

    let downlink = MediaCipher::from_token(&token).unwrap();
    let mut buffer = [0u8; 2048];
    let mut ack = None;
    for _ in 0..8 {
        let length = sink.recv(&mut buffer).unwrap();
        let (_, plain) = downlink.open(12, &buffer[..length]).unwrap();
        let (header, payload) = PacketHeader::parse(&plain).unwrap();
        if header.packet_type == PacketType::InputAck {
            ack = Some(payload.to_vec());
            break;
        }
    }
    assert_eq!(ack.as_deref(), Some(&41u32.to_be_bytes()[..]));
    assert_eq!(sender.stats().input_acks_sent, 1);
}

#[test]
fn delay_gradient_stamps_departure_time_on_media_packets() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 88,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 8_000_000,
        data_shards: 4,
        parity_shards: 1,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 64,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: true,
    })
    .unwrap();

    let frame_data = vec![42u8; 32];
    sender.send_frame(&frame_data, 100, false).unwrap();

    let mut buffer = [0u8; 2048];
    let (length, _) = sink.recv_from(&mut buffer).unwrap();
    let (header, payload) = PacketHeader::parse(&buffer[..length]).unwrap();
    assert_eq!(header.session_id, 88);
    assert_eq!(header.packet_type, PacketType::Video);
    assert!(header.flags & crate::packet::PacketFlags::SEND_TIME != 0);
    assert!(header.send_time_us.is_some());
    assert_eq!(payload, &frame_data[..]);
}

#[test]
fn repairs_of_old_frames_do_not_hold_up_a_new_keyframe() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 77,
        peer: sink.local_addr().unwrap(),
        target_bitrate_bps: 1_000_000,
        data_shards: 10,
        parity_shards: 2,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 512,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: false,
    })
    .unwrap();
    let first = sender.send_frame(&vec![1; 64 * 1024], 1, true).unwrap();
    let mut buffer = [0u8; 2048];
    let mut next = || {
        let (length, _) = sink.recv_from(&mut buffer).ok()?;
        let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
        Some(header)
    };
    while next().is_some() {}

    // All of it was lost, and the receiver asks for it again.
    let lost = |frame_id, pts_us, groups: std::ops::Range<u16>| {
        for fec_group_id in groups {
            let request = NackRequest {
                frame_id,
                fec_group_id,
                pts_us,
                indices: (0..10).collect(),
            };
            sender.nack(request).unwrap();
        }
    };
    lost(first, 1, 0..13);
    assert_eq!(next().unwrap().frame_id, first);
    let second = sender.send_frame(&vec![2; 64 * 1024], 2, true).unwrap();
    let old = std::iter::from_fn(&mut next)
        .take_while(|header| header.frame_id == first)
        .count();
    assert!(old < 60, "{old} old packets went before the keyframe");

    // Whoever has the new keyframe needs nothing older.
    while next().is_some() {}
    lost(first, 1, 0..13);
    assert!(next().is_none());
    lost(second, 2, 13..26);
    assert_eq!(next().unwrap().frame_id, second);
}

#[test]
fn audio_is_not_blocked_by_slow_paced_video_frame() {
    let sink = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    sink.set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let sender = ThreadedSender::new(SenderConfig {
        session_id: 99,
        peer: sink.local_addr().unwrap(),
        // Low bitrate so a 32 KB frame takes ~130 ms to pace out.
        target_bitrate_bps: 1_000_000,
        data_shards: 10,
        parity_shards: 2,
        queue_frames: 4,
        max_datagram_size: HEADER_SIZE + 512,
        heartbeat_interval: Duration::from_mins(1),
        delay_gradient: false,
    })
    .unwrap();

    // Send a large video frame that requires pacing across ~130 ms.
    let big_frame = vec![7u8; 32 * 1024];
    sender.send_frame(&big_frame, 1_000, false).unwrap();
    // Immediately queue an audio frame after it.
    let format = crate::audio::AudioFormat {
        sample_rate: 48_000,
        channels: 2,
        frame_duration_us: 20_000,
    };
    sender.send_audio(&[1u8; 64], 2_000, format).unwrap();

    // The audio packet must arrive well before the 130 ms video pacing finishes.
    let start = Instant::now();
    let mut buffer = [0u8; 2048];
    let mut audio_elapsed = None;
    for _ in 0..128 {
        let (length, _) = sink.recv_from(&mut buffer).unwrap();
        let (header, _) = PacketHeader::parse(&buffer[..length]).unwrap();
        if header.packet_type == PacketType::Audio {
            audio_elapsed = Some(start.elapsed());
            break;
        }
    }
    let elapsed = audio_elapsed.expect("audio packet should arrive promptly");
    assert!(
        elapsed < Duration::from_millis(40),
        "audio was blocked behind video pacing: {elapsed:?}"
    );
}

#[test]
fn adaptive_tail_grace_exceeds_parity_spread() {
    let policy = crate::nack::NackPolicy::adaptive(Some(Duration::from_millis(20)));
    assert!(
        policy.tail_grace > PARITY_SPREAD,
        "adaptive tail_grace ({:?}) must exceed PARITY_SPREAD ({:?}) so deferred FEC parity is not prematurely NACKed",
        policy.tail_grace,
        PARITY_SPREAD
    );
}
