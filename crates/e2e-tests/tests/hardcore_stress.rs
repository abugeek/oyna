//! Hardcore automated stress tests for Oyna's Round 2 streaming optimizations:
//! 1. Zero-allocation steady-state packet seal/open hot path (`seal_into` / `open_into`).
//! 2. Heavy 2.4 GHz Wi-Fi packet loss, reordering, FEC + NACK video recovery & audio jitter recovery.
//! 3. Full back-to-back host <-> viewer session over UDP with rapid hardcore gaming pointer, key, and gamepad inputs.

#![allow(missing_docs, clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::collections::VecDeque;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_host_engine::{
    Backends, CaptureConfig, CaptureHandle, CaptureTarget, Clipboard, DisplayInfo, DisplaySource,
    EncodedFrame, EngineConfig, FrameSink, GamepadSink, GamepadSource, HostClock, HostPrompter,
    InputSink, InputSource, NoopObserver, OneOffDecision, PadSlots, PromptFuture, RumbleCallback,
    ViewerDecision, run_with_shutdown,
};
use oyna_protocol::{GamepadState, PadKind};
use oyna_transport::audio::{
    AudioDatagram, AudioFormat, AudioJitter, AudioJitterConfig, AudioSendState,
};
use oyna_transport::codec::{Codec, CodecSet};
use oyna_transport::crypto::{MediaCipher, SESSION_NONCE_LEN};
use oyna_transport::fec::FecConfig;
use oyna_transport::fragment::{Fragmenter, FrameRef};
use oyna_transport::packet::{MAX_DATAGRAM_SIZE, PacketFlags, PacketHeader, PacketType};
use oyna_transport::reassembler::{FrameAssembler, Ingest};
use oyna_viewer::{
    AccessUnit, Auth, CodecRequest, ConnectRequest, MediaTransport, PointerEvent, SessionSink,
    ViewerRuntime,
};
use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tokio::sync::watch;

#[global_allocator]
static GLOBAL: &StatsAlloc<std::alloc::System> = &INSTRUMENTED_SYSTEM;

// `Region::new(GLOBAL)` measures process-wide allocations, so tests in this
// binary serialize to prevent background test threads from skewing allocation counts.
static TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn zero_allocation_crypto_hot_path() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let nonce = [0x24u8; SESSION_NONCE_LEN];
    let seal_cipher = MediaCipher::from_session(&[0x42; 32], &nonce).expect("create seal cipher");
    let open_cipher = MediaCipher::from_session(&[0x42; 32], &nonce).expect("create open cipher");

    let mut plain = vec![0xABu8; 1_100];
    let mut header = PacketHeader {
        packet_type: PacketType::Video,
        flags: PacketFlags::KEYFRAME | PacketFlags::SEND_TIME,
        session_id: 7,
        sequence: 1,
        frame_id: 1,
        pts_us: 1_000,
        frame_size: 1_100,
        fragment_index: 0,
        fragment_count: 1,
        fec_group_id: 0,
        fec_index: 0,
        fec_data_count: 1,
        fec_parity_count: 0,
        payload_len: 1_100,
        frame_checksum: 0,
        send_time_us: Some(0),
        input_seq: None,
    };

    let mut sealed = Vec::with_capacity(2048);
    let mut opened = Vec::with_capacity(2048);
    let mut datagram = header.encode(&plain).expect("encode datagram");

    // Warm up capacity outside the allocation measurement region.
    for seq in 1..=8u32 {
        header.sequence = seq;
        header
            .write_into(&mut datagram)
            .expect("write warmup header");
        seal_cipher
            .seal_into(7, u64::from(seq), &datagram, Some(seq * 100), &mut sealed)
            .expect("warmup seal");
        let counter = open_cipher
            .open_into(7, &sealed, &mut opened)
            .expect("warmup open");
        assert_eq!(counter, u64::from(seq));
    }

    let region = Region::new(GLOBAL);
    for seq in 9..=1_008u32 {
        header.sequence = seq;
        header
            .write_into(&mut datagram)
            .expect("write steady header");
        let body_byte = u8::try_from(seq & 0xFF).unwrap_or(0);
        plain[0] = body_byte;
        let header_len = header.wire_len();
        datagram[header_len..].copy_from_slice(&plain);

        seal_cipher
            .seal_into(7, u64::from(seq), &datagram, Some(seq * 100), &mut sealed)
            .expect("steady-state seal");
        let counter = open_cipher
            .open_into(7, &sealed, &mut opened)
            .expect("steady-state open");

        assert_eq!(counter, u64::from(seq));
        assert_eq!(&opened[44..48], &(seq * 100).to_be_bytes());
        assert_eq!(opened[header_len], body_byte);
    }
    let stats = region.change();
    assert_eq!(
        stats.allocations, 0,
        "steady-state seal_into/open_into must perform zero heap allocations, got {stats:?}"
    );
}

#[test]
fn hardcore_video_audio_under_2g4_wifi_loss_and_reorder() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Deterministic PRNG (xorshift64) simulating 2.4 GHz Wi-Fi burst loss & packet reordering.
    let mut rng_state: u64 = 0x5EED_2400_CAFE_BABEu64;
    let mut next_u32 = || {
        rng_state ^= rng_state << 13;
        rng_state ^= rng_state >> 7;
        rng_state ^= rng_state << 17;
        u32::try_from(rng_state & 0xFFFF_FFFF).unwrap_or(0)
    };

    let mut fragmenter = Fragmenter::new(
        7,
        MAX_DATAGRAM_SIZE,
        FecConfig::new(4, 2).expect("fec config"),
    )
    .expect("fragmenter");
    let mut assembler = FrameAssembler::new(7);
    let mut total_frames_sent = 0u32;
    let mut total_frames_recovered = 0u32;

    for frame_id in 1..=120u32 {
        total_frames_sent += 1;
        let is_keyframe = frame_id == 1 || frame_id % 30 == 0;
        let payload_len = if is_keyframe { 38_000 } else { 11_500 };
        let payload: Vec<u8> = (0..payload_len)
            .map(|i| u8::try_from((i + usize::try_from(frame_id).unwrap_or(0)) & 0xFF).unwrap_or(0))
            .collect();

        let packets = fragmenter
            .fragment(FrameRef {
                frame_id,
                pts_us: frame_id * 16_666,
                keyframe: is_keyframe,
                data: &payload,
                input_seq: None,
            })
            .expect("fragment frame");

        let mut wire_queue: VecDeque<Vec<u8>> = VecDeque::new();
        let mut dropped = Vec::new();

        for (idx, pkt) in packets.into_iter().enumerate() {
            let r = next_u32() % 100;
            // ~12% loss on data shards while preserving enough parity/data to recover via FEC + NACK
            if r < 12 && idx % 5 != 4 {
                dropped.push(pkt);
            } else if r < 24 && !wire_queue.is_empty() {
                wire_queue.push_front(pkt);
            } else {
                wire_queue.push_back(pkt);
            }
        }

        let mut recovered = false;
        while let Some(pkt) = wire_queue.pop_front() {
            if let Ok(Ingest::Frame(frame)) = assembler.ingest_datagram(&pkt) {
                assert_eq!(frame.frame_id, frame_id);
                assert_eq!(frame.data, payload);
                recovered = true;
                break;
            }
        }

        // Simulate NACK retransmit of dropped shards if FEC alone was not enough
        if !recovered {
            for pkt in dropped {
                if let Ok(Ingest::Frame(frame)) = assembler.ingest_datagram(&pkt) {
                    assert_eq!(frame.frame_id, frame_id);
                    assert_eq!(frame.data, payload);
                    recovered = true;
                    break;
                }
            }
        }

        if recovered {
            total_frames_recovered += 1;
        }
    }

    assert_eq!(
        total_frames_recovered, total_frames_sent,
        "all 120 video frames must recover cleanly under 12% 2.4 GHz loss + reorder"
    );

    // Verify AudioSendState 2x redundancy (total 3 frames per datagram) + AudioJitter recovery under loss
    let fmt = AudioFormat {
        channels: 2,
        sample_rate: 48_000,
        frame_duration_us: 20_000,
    };
    let mut audio_send = AudioSendState::new(32);
    audio_send.set_redundancy(2);
    let mut audio_jitter = AudioJitter::new(AudioJitterConfig::default());
    let t0 = Instant::now();
    let mut sent_audio = 0u32;
    let mut popped_audio = 0u32;

    for idx in 0..100u32 {
        sent_audio += 1;
        let pts_us = u64::from(idx) * 20_000;
        let sim_now = t0 + Duration::from_millis(u64::from(idx) * 20);
        let opus_frame = vec![u8::try_from(idx & 0xFF).unwrap_or(0); 80];
        let datagram = audio_send
            .next_datagram(7, MAX_DATAGRAM_SIZE, fmt, pts_us, &opus_frame)
            .expect("audio datagram");

        // Drop 18% of datagrams randomly (including bursts) — redundancy repairs isolated & 2-packet losses
        if next_u32() % 100 >= 18 {
            let (hdr, payload) = PacketHeader::parse(&datagram).expect("parse audio header");
            let decoded = AudioDatagram::from_packet(&hdr, payload).expect("decode audio datagram");
            audio_jitter.push(&decoded.frames, sim_now);
        }

        popped_audio +=
            u32::try_from(audio_jitter.pop(sim_now + Duration::from_millis(40)).len()).unwrap_or(0);
    }
    // Drain remaining frames after hold window
    let end_now = t0 + Duration::from_millis(2_500);
    popped_audio += u32::try_from(audio_jitter.pop(end_now).len()).unwrap_or(0);

    assert!(
        popped_audio >= sent_audio - 5,
        "audio jitter with 2x redundancy should recover >=95% under 18% loss: popped {popped_audio} / {sent_audio}"
    );
}

struct SyntheticClock {
    origin: Instant,
}

impl HostClock for SyntheticClock {
    fn now_us(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

struct SyntheticDisplaySource {
    width: u32,
    height: u32,
    clock: Arc<SyntheticClock>,
}

struct SyntheticCaptureHandle {
    stop: Arc<AtomicBool>,
}

impl CaptureHandle for SyntheticCaptureHandle {
    fn reconfigure(&mut self, _target: CaptureTarget) {}

    fn set_bitrate_bps(&mut self, _bitrate_bps: u32) {}

    fn set_fps(&mut self, _fps: u32) {}

    fn request_keyframe(&mut self) {}

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl DisplaySource for SyntheticDisplaySource {
    fn codecs(&self) -> CodecSet {
        CodecSet::EMPTY.with(Codec::H264)
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        Ok(DisplayInfo {
            index,
            width: self.width,
            height: self.height,
        })
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        let stop = Arc::clone(&config.stop);
        let thread_stop = Arc::clone(&stop);
        let force = Arc::clone(&config.force_keyframe);
        let clock = Arc::clone(&self.clock);
        std::thread::spawn(move || {
            let mut seq = 0u32;
            let mut pts_us = 0u64;
            while !thread_stop.load(Ordering::Relaxed) {
                let keyframe =
                    seq == 0 || seq.is_multiple_of(30) || force.swap(false, Ordering::Relaxed);
                let mut frame = if keyframe {
                    vec![
                        0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x1F, 0x00, 0x00, 0x00, 0x01,
                        0x68, 0xEE, 0x3C, 0x80, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84,
                    ]
                } else {
                    vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, 0x02]
                };
                frame.extend_from_slice(&seq.to_le_bytes());
                frame.resize(256, 0x77);
                let now = clock.now_us();
                sink.on_encoded(EncodedFrame {
                    data: &frame,
                    keyframe,
                    pts_us,
                    capture_host_us: now,
                    send_host_us: now.saturating_add(300),
                });
                pts_us = pts_us.saturating_add(16_666);
                seq = seq.wrapping_add(1);
                std::thread::sleep(Duration::from_millis(16));
            }
        });
        Ok(Box::new(SyntheticCaptureHandle { stop }))
    }
}

struct CountingInputSink {
    pointer_events: Arc<AtomicUsize>,
    key_events: Arc<AtomicUsize>,
}

impl InputSink for CountingInputSink {
    fn pointer(&mut self, _buttons: u8, _x: u16, _y: u16) {
        self.pointer_events.fetch_add(1, Ordering::Relaxed);
    }

    fn relative_pointer(
        &mut self,
        _buttons: u8,
        _dx: i16,
        _dy: i16,
        _scroll_x: i16,
        _scroll_y: i16,
    ) {
        self.pointer_events.fetch_add(1, Ordering::Relaxed);
    }

    fn scroll(&mut self, _scroll_x: i16, _scroll_y: i16) {
        self.pointer_events.fetch_add(1, Ordering::Relaxed);
    }

    fn key(&mut self, _down: bool, _keysym: u32) {
        self.key_events.fetch_add(1, Ordering::Relaxed);
    }

    fn release_all(&mut self) {}
}

struct CountingInputSource {
    pointer_events: Arc<AtomicUsize>,
    key_events: Arc<AtomicUsize>,
}

impl InputSource for CountingInputSource {
    fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
        Box::new(CountingInputSink {
            pointer_events: Arc::clone(&self.pointer_events),
            key_events: Arc::clone(&self.key_events),
        })
    }
}

struct CountingPadSink {
    updates: Arc<AtomicUsize>,
}

impl GamepadSink for CountingPadSink {
    fn attach(&mut self, _slot: u8, _kind: PadKind, _name: &str) -> bool {
        true
    }

    fn update(&mut self, _slot: u8, _state: &GamepadState) {
        self.updates.fetch_add(1, Ordering::Relaxed);
    }

    fn detach(&mut self, _slot: u8) {}
}

struct CountingGamepadSource {
    updates: Arc<AtomicUsize>,
}

impl GamepadSource for CountingGamepadSource {
    fn open(&self, _rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        Box::new(CountingPadSink {
            updates: Arc::clone(&self.updates),
        })
    }
}

struct NoopClipboard;

impl Clipboard for NoopClipboard {
    fn read_text(&self) -> Option<String> {
        None
    }

    fn write_text(&self, _text: &str) -> bool {
        true
    }
}

struct AllowAllPrompter;

impl HostPrompter for AllowAllPrompter {
    fn confirm_viewer(&self, _peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async { ViewerDecision::Control })
    }

    fn ask_one_off(&self, _peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async { OneOffDecision::Control })
    }

    fn ask_remember(&self, _peer: SocketAddr) -> PromptFuture<'_, bool> {
        Box::pin(async { false })
    }
}

struct CountingSessionSink {
    video_frames: AtomicUsize,
}

impl SessionSink for CountingSessionSink {
    fn on_video(&self, _frame: AccessUnit<'_>) {
        self.video_frames.fetch_add(1, Ordering::Relaxed);
    }
}

#[test]
fn hardcore_back_to_back_full_session_with_rapid_input() {
    let _guard = TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async move {
        run_back_to_back_session_stress().await;
    });
}

async fn run_back_to_back_session_stress() {
    let pointer_events = Arc::new(AtomicUsize::new(0));
    let key_events = Arc::new(AtomicUsize::new(0));
    let pad_updates = Arc::new(AtomicUsize::new(0));

    let probe = TcpListener::bind(("127.0.0.1", 0)).expect("bind free port");
    let port = probe.local_addr().expect("local addr").port();
    drop(probe);

    let config = EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 60,
        bitrate_kbps: 8_000,
        monitor: 0,
        max_viewers: 2,
        require_consent: false,
        view_only: false,
        headless: false,
        opus: false,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: false,
        log_input: false,
        pairing_key_file: None,
        device: None,
        approvals: None,
        instance_name: "stress-host".to_owned(),
        platform: "test".to_owned(),
    };

    let clock = Arc::new(SyntheticClock {
        origin: Instant::now(),
    });
    let pad_source = CountingGamepadSource {
        updates: Arc::clone(&pad_updates),
    };
    let backends = Backends {
        display: Arc::new(SyntheticDisplaySource {
            width: 1920,
            height: 1080,
            clock: Arc::clone(&clock),
        }),
        input: Arc::new(CountingInputSource {
            pointer_events: Arc::clone(&pointer_events),
            key_events: Arc::clone(&key_events),
        }),
        gamepads: Arc::new(Mutex::new(PadSlots::open(&pad_source))),
        audio: None,
        audio_mute: None,
        clipboard: Arc::new(NoopClipboard),
        files: None,
        advertiser: None,
        clock,
        prompter: Arc::new(AllowAllPrompter),
        observer: Arc::new(NoopObserver),
        power: None,
        wake: None,
        permissions: None,
        fullscreen: None,
        display_selector: None,
        cursor: None,
        drops: None,
        coordinator: None,
    };

    let (shutdown, shutdown_rx) = watch::channel(false);
    let host_task = tokio::spawn(async move {
        let _ = run_with_shutdown(config, backends, shutdown_rx).await;
    });

    for _ in 0..100 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut req = ConnectRequest::new("127.0.0.1", port);
    req.auth = Auth::Plain;
    req.codec = CodecRequest::Single(Codec::H264);
    req.media = MediaTransport::Udp;
    req.fps = 60;
    req.bitrate_kbps = 12_000;

    let sink = Arc::new(CountingSessionSink {
        video_frames: AtomicUsize::new(0),
    });

    let handle = ViewerRuntime::new()
        .with_isolated_preconnect_pool()
        .connect(&req, Arc::clone(&sink) as Arc<dyn SessionSink>)
        .await
        .expect("connect viewer");

    assert!(handle.attach_pad(0, PadKind::Xbox, "StressPad"));

    for tick in 0..240u32 {
        let px = u16::try_from((tick * 7) % 1920).unwrap_or(0);
        let py = u16::try_from((tick * 11) % 1080).unwrap_or(0);
        let ev = if tick % 2 == 0 {
            PointerEvent::button(px, py, 1, true)
        } else {
            PointerEvent::moved(px, py)
        };
        handle.send_pointer(ev);
        handle.send_key(tick % 2 == 0, 0x0077);
        handle.update_pad(GamepadState {
            pad: 0,
            buttons: tick & 0xFFFF,
            left_trigger: u16::try_from((tick * 257) & 0xFFFF).unwrap_or(0),
            right_trigger: u16::try_from(((255 - (tick & 0xFF)) * 257) & 0xFFFF).unwrap_or(0),
            left_stick_x: i16::try_from((i32::try_from(tick).unwrap_or(0) * 200) % 32_000)
                .unwrap_or(0),
            left_stick_y: -12_000,
            right_stick_x: 8_000,
            right_stick_y: -8_000,
        });
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    tokio::time::sleep(Duration::from_millis(150)).await;

    let got_video = sink.video_frames.load(Ordering::Relaxed);
    let got_pointers = pointer_events.load(Ordering::Relaxed);
    let got_keys = key_events.load(Ordering::Relaxed);
    let got_pads = pad_updates.load(Ordering::Relaxed);

    handle.close();
    let _ = shutdown.send(true);
    let _ = host_task.await;

    assert!(
        got_video > 0,
        "expected UDP video frames delivered to viewer, got {got_video}"
    );
    assert!(
        got_pointers >= 150,
        "expected >=150 delivered pointer events under rapid input, got {got_pointers}"
    );
    assert!(
        got_keys >= 150,
        "expected >=150 delivered key events under rapid input, got {got_keys}"
    );
    assert!(
        got_pads >= 150,
        "expected >=150 delivered gamepad updates under rapid input, got {got_pads}"
    );
}
