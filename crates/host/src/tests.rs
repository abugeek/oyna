//! Behaviour locks for the engine: admission, control handling, the
//! capabilities document, the media sink's timing gate, and the parameter-set
//! repair.
//!
//! These assertions were written against the Windows host before the
//! extraction and moved here with the code, so the refactor is measured
//! against the same expectations on every platform.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_protocol::{
    ACK_STATUS_BUSY, CONTROL_REQUEST_CAPABILITIES, CONTROL_REQUEST_KEYFRAME, CONTROL_SET_BITRATE,
    CONTROL_SET_FPS, ControlEvent, HELLO_FLAG_MATCH_REFRESH, Hello, InputBatch, InputEvent,
    TYPE_ACK, TYPE_CAPABILITIES, TYPE_HELLO, TYPE_INPUT_SEQ, TYPE_PONG, control_packet,
    mouse_packet, packet, ping_packet,
};
use oyna_transport::codec::{Codec, CodecSet};

use crate::{AudioMuteControl, MuteGuard};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::admission::{
    self, AdmissionPolicy, ONE_OFF_CONTROL_DELAY, ViewerAccess, ViewerSlot, authorize_viewer,
};
use crate::backend::{
    Backends, CaptureConfig, CaptureHandle, CaptureTarget, Clipboard, CursorSource, CursorState,
    DisplayInfo, DisplayLease, DisplaySelector, DisplaySource, EncodedFrame, FileSinkSource,
    FrameSink, GamepadSink, GamepadSource, HostClock, InputSink, InputSource, PermissionSource,
    RumbleCallback, ViewerScreen, WakeSource,
};
use crate::capabilities::Capabilities;
use crate::control::{ControlLimits, EncoderTarget, handle_control, rfb_buttons, scaled_dimension};
use crate::engine::EngineConfig;
use crate::observer::NoopObserver;
use crate::parameter_sets::ensure_parameter_sets;
use crate::power::{CountingPower, PowerScope, SessionPower};
use crate::prompter::{HostPrompter, OneOffDecision, PromptFuture, ViewerDecision};
use crate::session::{MediaKeys, MediaSink, read_packet, send_ack};
use oyna_protocol::files::{
    FileData, FileDone, FileOffer, FileReply, FileSink, OfferedFile, ReplyStatus, SinkError,
};
use oyna_protocol::{
    TYPE_FILE_CANCEL, TYPE_FILE_CREDIT, TYPE_FILE_DATA, TYPE_FILE_DONE, TYPE_FILE_OFFER,
    TYPE_FILE_REPLY,
};

fn peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)), 5555)
}

/// A loopback peer, for tests that read the session's OYN2 datagrams.
fn local_peer() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 5555)
}

fn test_config() -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_string(),
        port: 0,
        fps: 60,
        bitrate_kbps: 20_000,
        monitor: 0,
        max_viewers: 1,
        require_consent: false,
        view_only: false,
        headless: false,
        opus: true,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: false,
        log_input: false,
        pairing_key_file: None,
        device: None,
        approvals: None,
        instance_name: "Test host".to_string(),
        platform: "test".to_string(),
    }
}

#[derive(Default)]
struct SinkSlot(Mutex<Option<Arc<dyn FrameSink>>>);

impl std::fmt::Debug for SinkSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SinkSlot")
    }
}

#[derive(Debug, Default)]
struct FakeState {
    immediate_frame: Option<tokio::sync::Notify>,
    finish_open: Option<Mutex<std::sync::mpsc::Receiver<()>>>,
    finish_refresh: Option<Mutex<std::sync::mpsc::Receiver<u16>>>,
    prepared_displays: AtomicUsize,
    codec_probes: AtomicUsize,
    opened: AtomicUsize,
    keyframes: AtomicUsize,
    reconfigured: AtomicUsize,
    bitrate_bps: AtomicU32,
    fps: AtomicU32,
    /// The rate `match_refresh` reports; `0` means "cannot change it".
    match_rate: AtomicU32,
    stopped: AtomicBool,
    released: AtomicBool,
    pointers: Mutex<Vec<(u8, u16, u16)>>,
    relative: Mutex<Vec<(u8, i16, i16)>>,
    scrolls: Mutex<Vec<(i16, i16)>>,
    keys: Mutex<Vec<(bool, u32)>>,
    clipboard: Mutex<String>,
    pictures: bool,
    picture: Mutex<Vec<u8>>,
    sink: SinkSlot,
}

struct FakeDisplay(Arc<FakeState>);

impl DisplaySource for FakeDisplay {
    fn prepare_display(&self, _index: usize) {
        self.0.prepared_displays.fetch_add(1, Ordering::Relaxed);
    }

    fn codecs(&self) -> CodecSet {
        self.0.codec_probes.fetch_add(1, Ordering::Relaxed);
        CodecSet::EMPTY.with(Codec::H264)
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        Ok(DisplayInfo {
            index,
            width: 1920,
            height: 1080,
        })
    }

    fn output_refresh_hz(&self, _index: usize) -> Option<u16> {
        let rx = self.0.finish_refresh.as_ref()?;
        rx.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .ok()
    }

    fn match_refresh(&self, _index: usize, _width: u32, _height: u32, _fps: u32) -> Option<u32> {
        let rate = self.0.match_rate.load(Ordering::Relaxed);
        (rate > 0).then_some(rate)
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        self.0.opened.fetch_add(1, Ordering::Relaxed);
        self.0.fps.store(config.fps, Ordering::Relaxed);
        self.0
            .bitrate_bps
            .store(config.bitrate_bps, Ordering::Relaxed);
        if let Some(encoded) = &self.0.immediate_frame {
            sink.on_encoded(EncodedFrame {
                data: b"first",
                keyframe: true,
                pts_us: 0,
                capture_host_us: 10,
                send_host_us: 20,
            });
            encoded.notify_one();
            if let Some(finish) = &self.0.finish_open {
                finish
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .expect("viewer received first video before capture returned");
            }
        }
        *self.0.sink.0.lock().expect("sink") = Some(sink);
        Ok(Box::new(FakeCapture(Arc::clone(&self.0))))
    }
}

struct FakeCapture(Arc<FakeState>);

impl CaptureHandle for FakeCapture {
    fn reconfigure(&mut self, target: CaptureTarget) {
        self.0.reconfigured.fetch_add(1, Ordering::Relaxed);
        self.0
            .bitrate_bps
            .store(target.bitrate_bps, Ordering::Relaxed);
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        self.0.bitrate_bps.store(bitrate_bps, Ordering::Relaxed);
    }

    fn set_fps(&mut self, fps: u32) {
        self.0.fps.store(fps, Ordering::Relaxed);
    }

    fn request_keyframe(&mut self) {
        self.0.keyframes.fetch_add(1, Ordering::Relaxed);
    }

    fn stop(&mut self) {
        self.0.stopped.store(true, Ordering::Relaxed);
    }
}

struct FakeInput(Arc<FakeState>);

impl InputSource for FakeInput {
    fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
        Box::new(FakeInputSink(Arc::clone(&self.0)))
    }
}

struct FakeInputSink(Arc<FakeState>);

impl InputSink for FakeInputSink {
    fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        if let Ok(mut pointers) = self.0.pointers.lock() {
            pointers.push((buttons, x, y));
        }
    }

    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, _scroll_x: i16, _scroll_y: i16) {
        if let Ok(mut relative) = self.0.relative.lock() {
            relative.push((buttons, dx, dy));
        }
    }

    fn scroll(&mut self, scroll_x: i16, scroll_y: i16) {
        if let Ok(mut scrolls) = self.0.scrolls.lock() {
            scrolls.push((scroll_x, scroll_y));
        }
    }

    fn key(&mut self, down: bool, keysym: u32) {
        if let Ok(mut keys) = self.0.keys.lock() {
            keys.push((down, keysym));
        }
    }

    fn release_all(&mut self) {
        self.0.released.store(true, Ordering::Relaxed);
    }
}

/// A virtual-pad sink that records the snapshots it was given.
#[derive(Debug, Default)]
struct RecordingPads {
    updates: Arc<Mutex<Vec<(u8, u32)>>>,
}

impl GamepadSource for RecordingPads {
    fn open(&self, _rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        Box::new(RecordingPadSink {
            updates: Arc::clone(&self.updates),
        })
    }
}

struct RecordingPadSink {
    updates: Arc<Mutex<Vec<(u8, u32)>>>,
}

impl GamepadSink for RecordingPadSink {
    fn attach(&mut self, _slot: u8, _kind: oyna_protocol::PadKind, _name: &str) -> bool {
        true
    }

    fn update(&mut self, slot: u8, state: &oyna_protocol::GamepadState) {
        if let Ok(mut updates) = self.updates.lock() {
            updates.push((slot, state.buttons));
        }
    }

    fn detach(&mut self, _slot: u8) {}
}

struct FakeClipboard(Arc<FakeState>);

impl Clipboard for FakeClipboard {
    fn carries_pictures(&self) -> bool {
        self.0.pictures
    }

    fn write_picture(&self, picture: &[u8]) -> bool {
        *self.0.picture.lock().unwrap() = picture.to_vec();
        true
    }

    fn read_text(&self) -> Option<String> {
        self.0.clipboard.lock().ok().map(|text| text.clone())
    }

    fn write_text(&self, text: &str) -> bool {
        if let Ok(mut clipboard) = self.0.clipboard.lock() {
            *clipboard = text.to_string();
        }
        true
    }
}

/// Files a fake sink saved, by final name.
#[derive(Debug, Default)]
struct FakeFiles {
    files: Mutex<std::collections::BTreeMap<String, Vec<u8>>>,
    openings: AtomicUsize,
    aborts: AtomicUsize,
}

/// A sink that keeps the bytes, so a session-level test can check them.
struct MemoryFileSink(Arc<FakeFiles>, Option<(u16, String, Vec<u8>)>);

impl FileSink for MemoryFileSink {
    fn begin(&mut self, _transfer: u32, file_index: u16, name: &str) -> Result<(), SinkError> {
        self.0.openings.fetch_add(1, Ordering::Relaxed);
        self.1 = Some((file_index, name.to_string(), Vec::new()));
        Ok(())
    }

    fn write(&mut self, _index: u16, bytes: &[u8]) -> Result<(), SinkError> {
        if let Some((_, _, data)) = self.1.as_mut() {
            data.extend_from_slice(bytes);
        }
        Ok(())
    }

    fn finish(&mut self, _index: u16, size: u64) -> Result<String, SinkError> {
        let (_, name, data) = self.1.take().ok_or(SinkError::Io)?;
        if data.len() as u64 != size {
            return Err(SinkError::Io);
        }
        if let Ok(mut files) = self.0.files.lock() {
            files.insert(name.clone(), data);
        }
        Ok(name)
    }

    fn abort(&mut self) {
        self.0.aborts.fetch_add(1, Ordering::Relaxed);
        self.1 = None;
    }
}

struct MemoryFileSource(Arc<FakeFiles>);

impl FileSinkSource for MemoryFileSource {
    fn open(&self) -> Result<Box<dyn FileSink>, String> {
        Ok(Box::new(MemoryFileSink(Arc::clone(&self.0), None)))
    }
}

/// Records what the engine told a shell about received files and permissions.
#[derive(Debug, Default)]
struct RecordingObserver {
    activations: AtomicU64,
    received: Mutex<Vec<(u16, Vec<String>)>>,
    permission_problems: Mutex<Vec<String>>,
}

impl RecordingObserver {
    fn permission_problems(&self) -> Vec<String> {
        self.permission_problems
            .lock()
            .map_or_default(|problems| problems.clone())
    }
}

impl crate::observer::HostObserver for RecordingObserver {
    fn session_activated(&self, _peer: SocketAddr) {
        self.activations.fetch_add(1, Ordering::SeqCst);
    }

    fn files_received(&self, _peer: SocketAddr, saved: u16, names: &[String]) {
        if let Ok(mut received) = self.received.lock() {
            received.push((saved, names.to_vec()));
        }
    }

    fn permission_problem(&self, message: &str) {
        if let Ok(mut problems) = self.permission_problems.lock() {
            problems.push(message.to_owned());
        }
    }
}

#[derive(Debug, Default)]
struct FakeClock(AtomicU64);

impl HostClock for FakeClock {
    fn now_us(&self) -> u64 {
        self.0.fetch_add(1_000, Ordering::Relaxed) + 1_000
    }
}

#[derive(Debug, Clone)]
struct FakePrompter {
    viewer: ViewerDecision,
    one_off: OneOffDecision,
    remember: bool,
    /// Answer to [`HostPrompter::confirm_files`].
    files: bool,
    /// Every file prompt this fake was asked, for assertions.
    file_prompts: Arc<Mutex<Vec<Vec<crate::prompter::FilePrompt>>>>,
}

impl FakePrompter {
    fn control() -> Self {
        Self {
            viewer: ViewerDecision::Control,
            one_off: OneOffDecision::Control,
            remember: false,
            files: true,
            file_prompts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn decline() -> Self {
        Self {
            viewer: ViewerDecision::Deny,
            one_off: OneOffDecision::Deny,
            remember: false,
            files: false,
            file_prompts: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Answers file prompts with `files`, recording each list.
    fn files(files: bool, recorded: Arc<Mutex<Vec<Vec<crate::prompter::FilePrompt>>>>) -> Self {
        Self {
            viewer: ViewerDecision::Control,
            one_off: OneOffDecision::Control,
            remember: false,
            files,
            file_prompts: recorded,
        }
    }
}

impl HostPrompter for FakePrompter {
    fn confirm_viewer(&self, _peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        let decision = self.viewer;
        Box::pin(async move { decision })
    }

    fn ask_one_off(&self, _peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        let decision = self.one_off;
        Box::pin(async move { decision })
    }

    fn ask_remember(&self, _peer: SocketAddr) -> PromptFuture<'_, bool> {
        let remember = self.remember;
        Box::pin(async move { remember })
    }

    fn confirm_files(
        &self,
        _peer: SocketAddr,
        files: &[crate::prompter::FilePrompt],
    ) -> PromptFuture<'_, bool> {
        let answer = self.files;
        let recorded = Arc::clone(&self.file_prompts);
        let files = files.to_vec();
        Box::pin(async move {
            recorded.lock().expect("file prompts").push(files);
            answer
        })
    }
}

fn test_backends(state: &Arc<FakeState>, prompter: FakePrompter) -> Backends {
    Backends {
        display: Arc::new(FakeDisplay(Arc::clone(state))),
        input: Arc::new(FakeInput(Arc::clone(state))),
        gamepads: crate::no_gamepads(),
        audio: None,
        audio_mute: None,
        clipboard: Arc::new(FakeClipboard(Arc::clone(state))),
        files: None,
        advertiser: None,
        clock: Arc::new(FakeClock::default()),
        prompter: Arc::new(prompter),
        observer: Arc::new(NoopObserver),
        power: None,
        wake: None,
        permissions: None,
        fullscreen: None,
        display_selector: None,
        cursor: None,
        drops: None,
        coordinator: None,
    }
}

fn test_backends_with_files(
    state: &Arc<FakeState>,
    prompter: FakePrompter,
    files: &Arc<FakeFiles>,
    observer: Arc<dyn crate::observer::HostObserver>,
) -> Backends {
    Backends {
        display: Arc::new(FakeDisplay(Arc::clone(state))),
        input: Arc::new(FakeInput(Arc::clone(state))),
        gamepads: crate::no_gamepads(),
        audio: None,
        audio_mute: None,
        clipboard: Arc::new(FakeClipboard(Arc::clone(state))),
        files: Some(Arc::new(MemoryFileSource(Arc::clone(files)))),
        advertiser: None,
        clock: Arc::new(FakeClock::default()),
        prompter: Arc::new(prompter),
        observer,
        power: None,
        wake: None,
        permissions: None,
        fullscreen: None,
        display_selector: None,
        cursor: None,
        drops: None,
        coordinator: None,
    }
}

#[tokio::test]
async fn idle_listener_skips_media_and_stops_when_its_owner_is_dropped() {
    let state = Arc::new(FakeState::default());
    let backends = test_backends(&state, FakePrompter::control());
    let (owner, shutdown) = tokio::sync::watch::channel(false);
    drop(owner);
    tokio::time::timeout(
        Duration::from_secs(2),
        crate::engine::run_with_shutdown(test_config(), backends, shutdown),
    )
    .await
    .expect("listener stopped when the owner exited")
    .expect("listener ran on an ephemeral loopback port");
    assert_eq!(state.codec_probes.load(Ordering::Relaxed), 0);
    assert_eq!(state.opened.load(Ordering::Relaxed), 0);
}

/// Two grants missing, for the startup probe test.
#[derive(Debug)]
struct TwoMissingPermissions;

impl PermissionSource for TwoMissingPermissions {
    fn missing(&self) -> Vec<String> {
        vec![
            "Screen Recording permission is missing.".to_owned(),
            "Accessibility permission is missing.".to_owned(),
        ]
    }
}

#[test]
fn missing_permissions_reach_the_shell_one_message_each() {
    let state = Arc::new(FakeState::default());
    let observer = Arc::new(RecordingObserver::default());
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.observer = Arc::clone(&observer) as Arc<dyn crate::observer::HostObserver>;
    backends.permissions = Some(Arc::new(TwoMissingPermissions));

    crate::engine::report_missing_permissions(&backends);

    assert_eq!(
        observer.permission_problems(),
        vec![
            "Screen Recording permission is missing.".to_owned(),
            "Accessibility permission is missing.".to_owned(),
        ]
    );
}

/// Two interfaces a fake Mac could be woken on.
#[derive(Debug)]
struct FakeWake;

impl WakeSource for FakeWake {
    fn interfaces(&self) -> Vec<oyna_protocol::WakeInterface> {
        vec![
            oyna_protocol::WakeInterface {
                mac: [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56],
                broadcast: [192, 168, 1, 255],
            },
            oyna_protocol::WakeInterface {
                mac: [0x00, 0x1b, 0x63, 0x00, 0x00, 0x01],
                broadcast: [10, 0, 255, 255],
            },
        ]
    }
}

fn hello_packet() -> Vec<u8> {
    hello_with_flags(0)
}

fn hello_with_flags(flags: u8) -> Vec<u8> {
    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    packet(TYPE_HELLO, 0, &hello.encode_payload())
}

fn control(command: u8, value: u32) -> Vec<u8> {
    packet(
        oyna_protocol::TYPE_CONTROL,
        0,
        &control_packet(command, value),
    )
}

/// Reads one packet, failing the test on a stall instead of hanging.
async fn next_packet<S>(stream: &mut S) -> (u8, Vec<u8>)
where
    S: AsyncRead + Unpin,
{
    tokio::time::timeout(Duration::from_secs(5), read_packet(stream))
        .await
        .expect("a packet within five seconds")
        .expect("a well-formed packet")
}

/// Reads until the engine answers a ping, so everything sent before the ping
/// has been handled by the session loop.
async fn sync<S>(stream: &mut S) -> (u8, Vec<u8>)
where
    S: AsyncRead + Unpin + AsyncWrite + Unpin,
{
    loop {
        let (kind, payload) = next_packet(stream).await;
        if kind == TYPE_PONG {
            return (kind, payload);
        }
    }
}

#[test]
fn stream_buttons_map_to_the_injector_convention() {
    // left stays left
    assert_eq!(rfb_buttons(1), 1);
    // protocol right (2) becomes the injector's right (4), middle (4) becomes 2
    assert_eq!(rfb_buttons(2), 4);
    assert_eq!(rfb_buttons(4), 2);
    assert_eq!(rfb_buttons(1 | 2 | 4), 7);
    assert_eq!(rfb_buttons(0), 0);
}

#[test]
fn abr_resolution_ladder_matches_720p_rungs() {
    assert_eq!(scaled_dimension(1280, 100), 1280);
    assert_eq!(scaled_dimension(1280, 75), 960);
    assert_eq!(scaled_dimension(1280, 50), 640);
    assert_eq!(scaled_dimension(720, 100), 720);
    assert_eq!(scaled_dimension(720, 75), 540);
    assert_eq!(scaled_dimension(720, 50), 360);
}

#[test]
fn a_requested_size_is_a_box_and_never_changes_the_shape() {
    // A MacBook screen on a phone that asks for 1080p: 16:9 would add bars.
    assert_eq!(crate::fit_size(2056, 1328, 1920, 1080), (1672, 1080));
    assert_eq!(crate::fit_size(1920, 1080, 1280, 720), (1280, 720));
    // A portrait screen, and a screen smaller than the request.
    assert_eq!(crate::fit_size(1080, 1920, 1920, 1080), (608, 1080));
    assert_eq!(crate::fit_size(1280, 720, 3840, 2160), (1280, 720));
}

#[tokio::test]
async fn timing_packet_cannot_leave_before_the_ack_gate_opens() {
    let (tx, mut rx) = mpsc::channel(8);
    let sink = MediaSink::new(
        None,
        tx.clone(),
        Codec::H264.wire_id(),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(crate::input_tag::InputTag::new()),
    );
    send_ack(&tx, 0, 1, 1280, 720, 60, 0, 1280.0, 720.0, 0, 0, 0).await;
    sink.on_encoded(EncodedFrame {
        data: b"frame",
        keyframe: true,
        pts_us: 10,
        capture_host_us: 100,
        send_host_us: 200,
    });
    let ack = rx.recv().await.expect("ack");
    assert_eq!(ack[4], oyna_protocol::TYPE_ACK);
    let video = rx.recv().await.expect("video");
    assert_eq!(video[4], oyna_protocol::TYPE_VIDEO);
    assert!(
        rx.try_recv().is_err(),
        "unarmed sink must not emit a timing packet"
    );

    sink.arm();
    sink.on_encoded(EncodedFrame {
        data: b"frame",
        keyframe: false,
        pts_us: 11,
        capture_host_us: 200,
        send_host_us: 900_000,
    });
    assert_eq!(
        rx.recv().await.expect("video")[4],
        oyna_protocol::TYPE_VIDEO
    );
    assert_eq!(
        rx.recv().await.expect("timing")[4],
        oyna_protocol::TYPE_TIMING
    );
}

#[test]
fn a_drop_inside_the_rate_limit_still_gets_its_keyframe() {
    let socket = std::net::UdpSocket::bind(("127.0.0.1", 0)).expect("bind");
    let sender = Arc::new(
        oyna_transport::ThreadedSender::new(oyna_transport::SenderConfig {
            session_id: 1,
            peer: socket.local_addr().expect("address"),
            target_bitrate_bps: 8_000_000,
            data_shards: 10,
            parity_shards: 1,
            queue_frames: 1,
            max_datagram_size: 1_200,
            heartbeat_interval: Duration::from_mins(1),
            delay_gradient: false,
        })
        .expect("sender"),
    );
    let force = Arc::new(AtomicBool::new(false));
    let (tx, _rx) = mpsc::channel(8);
    let sink = MediaSink::new(
        Some(Arc::clone(&sender)),
        tx,
        Codec::H264.wire_id(),
        Arc::clone(&force),
        Arc::new(AtomicU64::new(0)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        Arc::new(crate::input_tag::InputTag::new()),
    );
    let mut queued = 0;
    let mut encode = |keyframe, now_us, size| {
        sink.on_encoded(EncodedFrame {
            data: &vec![7; size],
            keyframe,
            pts_us: now_us,
            capture_host_us: now_us,
            send_host_us: now_us,
        });
        queued += 1;
        queued
    };
    let dropped = || sender.stats().dropped_frames;

    // Overflow the one-frame queue: the first drop asks at once.
    while dropped() == 0 {
        encode(false, 1_000_000, 60_000);
    }
    assert!(force.swap(false, Ordering::Relaxed));

    // More drops 100 ms later are rate-limited.
    let before = dropped();
    let mut total = 0;
    while dropped() == before {
        total = encode(false, 1_100_000, 60_000);
    }
    assert!(!force.load(Ordering::Relaxed));

    // Even with an empty queue, nothing goes out before the keyframe.
    let deadline = Instant::now() + Duration::from_secs(5);
    while sender.stats().frames_sent + dropped() < total {
        assert!(Instant::now() < deadline, "the sender never drained");
        std::thread::sleep(Duration::from_millis(5));
    }
    let settled = dropped();
    encode(false, 1_600_000, 100);
    assert_eq!(dropped(), settled + 1);
    assert!(
        force.swap(false, Ordering::Relaxed),
        "the rate-limited drop was forgotten"
    );

    // The keyframe repairs it, so nothing more is asked for.
    encode(true, 1_700_000, 100);
    let repaired = dropped();
    encode(false, 3_000_000, 100);
    assert!(!force.load(Ordering::Relaxed) || dropped() > repaired);
}

#[test]
fn parity_only_abr_change_leaves_the_encoder_alone() {
    let state = Arc::new(FakeState::default());
    let mut capture = FakeCapture(Arc::clone(&state));
    let mut target = EncoderTarget::new(1280, 720, 8_000_000, 30);

    assert!(!target.store(1280, 720, 8_000_000), "nothing changed");
    assert!(target.store(1280, 720, 6_800_000), "new bitrate");
    assert_eq!(target.bitrate_bps(), 6_800_000);
    assert!(target.store(960, 540, 6_800_000), "new size");
    assert_eq!(target.width(), 960);
    assert_eq!(target.fps(), 30, "ABR never touches the frame rate");

    // The session only calls interrupt-free reconfigures for a real change, and
    // a reconfigure never requests an IDR: the encoder restart does.
    capture.reconfigure(CaptureTarget {
        width: 960,
        height: 540,
        bitrate_bps: 6_800_000,
    });
    assert_eq!(state.reconfigured.load(Ordering::Relaxed), 1);
    assert_eq!(
        state.keyframes.load(Ordering::Relaxed),
        0,
        "the encoder restart, not the ABR handler, sends the IDR"
    );
}

#[test]
fn viewer_slots_cap_concurrency_and_free_on_drop() {
    let active = Arc::new(AtomicUsize::new(0));
    let first = ViewerSlot::acquire(&active, 2).expect("first slot");
    let second = ViewerSlot::acquire(&active, 2).expect("second slot");
    assert!(ViewerSlot::acquire(&active, 2).is_none(), "cap reached");
    drop(first);
    let third = ViewerSlot::acquire(&active, 2).expect("slot freed by drop");
    drop((second, third));
    assert_eq!(active.load(Ordering::Acquire), 0);
}

#[test]
fn av1_keyframe_without_sequence_header_gets_the_cached_one() {
    let cache = Mutex::new(std::collections::HashMap::new());
    let td = [0x12, 0x00];
    let seq = [0x0A, 0x03, 0xAA, 0xBB, 0xCC];
    let frame = [0x32, 0x02, 0x01, 0x02];
    let first = [td.as_slice(), seq.as_slice(), frame.as_slice()].concat();
    let bare = [td.as_slice(), frame.as_slice()].concat();

    // Nothing cached yet, so a bare keyframe is forwarded untouched.
    assert!(ensure_parameter_sets(&cache, &bare, true, Codec::Av1.wire_id()).is_none());
    assert!(ensure_parameter_sets(&cache, &first, true, Codec::Av1.wire_id()).is_none());
    let fixed =
        ensure_parameter_sets(&cache, &bare, true, Codec::Av1.wire_id()).expect("cached header");
    assert_eq!(fixed, first);
    // Delta frames are never rewritten.
    assert!(ensure_parameter_sets(&cache, &bare, false, Codec::Av1.wire_id()).is_none());
    // Unparseable data is passed through.
    assert!(ensure_parameter_sets(&cache, &[0x80, 0x00], true, Codec::Av1.wire_id()).is_none());
}

#[test]
fn partial_keyframe_gets_missing_parameter_sets_prepended() {
    let cache = Mutex::new(std::collections::HashMap::new());
    // HEVC NAL headers: VPS=32, SPS=33, PPS=34, IDR=19.
    let vps: [u8; 6] = [0, 0, 0, 1, 0x40, 0x01];
    let sps: [u8; 6] = [0, 0, 0, 1, 0x42, 0x01];
    let pps: [u8; 6] = [0, 0, 0, 1, 0x44, 0x01];
    let idr: [u8; 6] = [0, 0, 0, 1, 0x26, 0x01];
    let full = [
        vps.as_slice(),
        sps.as_slice(),
        pps.as_slice(),
        idr.as_slice(),
    ]
    .concat();
    let partial = [vps.as_slice(), sps.as_slice(), idr.as_slice()].concat();

    assert!(ensure_parameter_sets(&cache, &full, true, Codec::Hevc.wire_id()).is_none());
    let augmented =
        ensure_parameter_sets(&cache, &partial, true, Codec::Hevc.wire_id()).expect("missing PPS");
    assert!(augmented.starts_with(&pps));
    assert_eq!(&augmented[pps.len()..], partial.as_slice());
}

/// The capabilities JSON the Windows host has always sent. Viewers parse these
/// keys, so the bytes are pinned: a renamed or reordered key is a wire change.
const CAPABILITIES_GOLDEN: &str = r#"{"audio":true,"audioCodecs":["pcm","opus"],"clipboard":true,"displays":[{"height":1080,"id":0,"name":"Windows desktop","width":1920}],"frameRateControl":true,"heartbeat":true,"version":1}"#;

#[test]
fn capabilities_json_is_the_windows_golden() {
    let capabilities = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    let payload = capabilities.payload();
    let text = String::from_utf8(payload.clone()).expect("UTF-8");
    assert_eq!(text, CAPABILITIES_GOLDEN);

    // The same bytes the pre-extraction host produced through `oyna-protocol`.
    assert_eq!(
        payload,
        oyna_protocol::capabilities_packet(1920, 1080, true, true)[oyna_protocol::HEADER_SIZE..]
            .to_vec()
    );
    let full = capabilities.packet();
    assert_eq!(full[4], TYPE_CAPABILITIES);
    assert_eq!(full[5], 0, "capabilities carry no flags");
}

/// Plan 16 MD1: the object is additive. A host that does not serve extra
/// display streams sends exactly the golden bytes above.
#[test]
fn capabilities_advertise_multi_display_only_when_available() {
    use oyna_protocol::MultiDisplayCapability;

    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );

    let multi = plain.with_multi_display(Some(MultiDisplayCapability::current()));
    let json: serde_json::Value = serde_json::from_slice(&multi.payload()).expect("JSON");
    assert_eq!(
        json["multiDisplay"],
        serde_json::json!({"version": 1, "max": 3})
    );
    // Nothing else moved.
    let baseline: serde_json::Value =
        serde_json::from_str(CAPABILITIES_GOLDEN).expect("golden JSON");
    let mut without = json.clone();
    without
        .as_object_mut()
        .expect("object")
        .remove("multiDisplay");
    assert_eq!(without, baseline);
}

/// Plan 10 M2: `udpInput` is additive and only appears for a sealed session.
#[test]
fn capabilities_offer_udp_input_only_when_a_sealed_sender_exists() {
    use oyna_protocol::UdpInputCapability;

    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );

    let sealed = plain.with_udp_input(Some(UdpInputCapability::current()));
    let json: serde_json::Value = serde_json::from_slice(&sealed.payload()).expect("JSON");
    assert_eq!(json["udpInput"], serde_json::json!({"version": 2}));
    let baseline: serde_json::Value =
        serde_json::from_str(CAPABILITIES_GOLDEN).expect("golden JSON");
    let mut without = json;
    without.as_object_mut().expect("object").remove("udpInput");
    assert_eq!(without, baseline);
}

/// Phase 3 plan 03: `gamepad` is additive and only appears when this host can
/// inject a pad.
#[test]
fn capabilities_offer_gamepads_only_when_a_sink_exists() {
    use oyna_protocol::GamepadCapability;

    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );

    let with_pads = plain.with_gamepad(Some(GamepadCapability::current()));
    let json: serde_json::Value = serde_json::from_slice(&with_pads.payload()).expect("JSON");
    assert_eq!(
        json["gamepad"],
        serde_json::json!({"version": 1, "maxPads": 4, "kinds": ["xbox360"]})
    );
    let baseline: serde_json::Value =
        serde_json::from_str(CAPABILITIES_GOLDEN).expect("golden JSON");
    let mut without = json;
    without.as_object_mut().expect("object").remove("gamepad");
    assert_eq!(without, baseline);
}

/// Phase 3 plan 02: `game` is additive and only appears where game mode exists.
#[test]
fn capabilities_offer_game_mode_only_when_it_exists() {
    use oyna_protocol::GameCapability;

    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );

    let with_game = plain.with_game(Some(GameCapability::current()));
    let json: serde_json::Value = serde_json::from_slice(&with_game.payload()).expect("JSON");
    assert_eq!(json["game"], serde_json::json!({"version": 1}));
    let baseline: serde_json::Value =
        serde_json::from_str(CAPABILITIES_GOLDEN).expect("golden JSON");
    let mut without = json;
    without.as_object_mut().expect("object").remove("game");
    assert_eq!(without, baseline);
}

/// Phase 3 plan 08 M1: `maxFps` is additive, and a zero is not a ceiling.
#[test]
fn capabilities_advertise_the_host_frame_rate_ceiling() {
    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );

    let capped = plain.clone().with_max_fps(Some(144));
    let json: serde_json::Value = serde_json::from_slice(&capped.payload()).expect("JSON");
    assert_eq!(json["maxFps"], 144);
    let baseline: serde_json::Value =
        serde_json::from_str(CAPABILITIES_GOLDEN).expect("golden JSON");
    let mut without = json;
    without.as_object_mut().expect("object").remove("maxFps");
    assert_eq!(without, baseline);

    // A host that cannot say, or says zero, advertises nothing: a viewer that
    // read zero as a ceiling would ask for no frames at all.
    for absent in [None, Some(0)] {
        let json: serde_json::Value =
            serde_json::from_slice(&plain.clone().with_max_fps(absent).payload()).expect("JSON");
        assert!(
            json.get("maxFps").is_none(),
            "{absent:?} must not be advertised"
        );
    }
}

#[test]
fn clipboard_capabilities_follow_viewer_access() {
    let now = Instant::now();
    let trusted = ViewerAccess::new(false, now);
    let mut visitor = trusted;
    visitor.mark_one_off();
    let mut denied = trusted;
    denied.deny_clipboard();
    for (access, allowed) in [
        (visitor, false),
        (ViewerAccess::new(true, now), false),
        (denied, false),
        (trusted, true),
    ] {
        let caps = Capabilities::new(1920, 1080, true, true, "PC").with_clipboard(access, true);
        let json: serde_json::Value = serde_json::from_slice(&caps.payload()).expect("JSON");
        assert_eq!(json["clipboard"], allowed);
        assert_eq!(json.get("clipboardPictures").is_some(), allowed);
    }
}

/// `viewOnly` is additive and appears only for a watch-only viewer.
#[test]
fn capabilities_tell_a_watch_only_viewer_that_it_is_one() {
    let plain = Capabilities::new(1920, 1080, true, true, "Windows desktop");
    assert_eq!(
        String::from_utf8(plain.clone().with_view_only(false).payload()).expect("UTF-8"),
        CAPABILITIES_GOLDEN
    );
    let json: serde_json::Value =
        serde_json::from_slice(&plain.with_view_only(true).payload()).expect("JSON");
    assert_eq!(json["viewOnly"], true);
}

/// A host with no virtual pad never advertises one, so a viewer never attaches
/// a pad that nothing would inject.
#[test]
fn a_host_without_a_sink_advertises_no_gamepad() {
    let pads = crate::no_gamepads();
    assert!(!pads.lock().expect("lock").available());
}

#[test]
fn capabilities_list_opus_only_when_the_encoder_exists() {
    let codecs = |audio, opus| {
        let payload = Capabilities::new(1920, 1080, audio, opus, "Windows desktop").payload();
        let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
        json["audioCodecs"].clone()
    };
    assert_eq!(codecs(true, true), serde_json::json!(["pcm", "opus"]));
    assert_eq!(codecs(true, false), serde_json::json!(["pcm"]));
    assert_eq!(codecs(false, true), serde_json::json!([]));
}

#[test]
fn a_zero_viewer_limit_still_serves_one() {
    let policy = AdmissionPolicy {
        max_viewers: 0,
        require_consent: false,
        view_only: false,
    };
    assert_eq!(policy.slots(), 1, "zero would serve nobody");
}

#[tokio::test]
async fn full_host_answers_busy_without_serving_the_viewer() {
    let config = test_config();
    let state = Arc::new(FakeState::default());
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(8_192);

    client.write_all(&hello_packet()).await.expect("hello");
    // `has_slot == false` is how a connection that lost the race arrives here.
    let result = admission::admit_and_serve(
        host_side,
        peer(),
        &config,
        &backends,
        false,
        MediaKeys::default(),
        false,
        false,
        None,
        None,
        false,
    )
    .await;

    assert!(result.is_ok(), "the busy path is a clean rejection");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_ACK);
    let ack = oyna_protocol::HelloAck::decode(&payload).expect("helloAck");
    assert_eq!(ack.status, ACK_STATUS_BUSY);
    assert_eq!(ack.codec, Codec::H264.wire_id(), "codec is echoed back");
    assert_eq!((ack.width, ack.height, ack.fps), (0, 0, 0));
    assert_eq!(ack.display_id, 0);
    assert_eq!((ack.point_width, ack.point_height), (0.0, 0.0));
    assert_eq!(ack.transport, 0);
    assert_eq!(ack.udp_source_port, 0);
    assert_eq!(ack.uplink_flags, 0);
    assert_eq!(
        state.opened.load(Ordering::Relaxed),
        0,
        "no capture started"
    );
}

#[test]
fn a_trusted_viewer_does_not_prompt() {
    let mut config = test_config();
    config.require_consent = true;
    assert!(admission::AdmissionPolicy::from_config(&config).require_consent);
    assert!(
        !admission::AdmissionPolicy::for_trusted(&config).require_consent,
        "a paired device must connect without a prompt"
    );
}

#[tokio::test]
async fn a_declined_viewer_also_gets_the_busy_ack() {
    let mut config = test_config();
    config.require_consent = true;
    let state = Arc::new(FakeState::default());
    let backends = test_backends(&state, FakePrompter::decline());
    let (mut client, host_side) = tokio::io::duplex(8_192);

    client.write_all(&hello_packet()).await.expect("hello");
    let result = admission::admit_and_serve(
        host_side,
        peer(),
        &config,
        &backends,
        true,
        MediaKeys::default(),
        false,
        false,
        None,
        None,
        false,
    )
    .await;

    assert!(result.is_ok());
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_ACK);
    assert_eq!(
        payload[0], ACK_STATUS_BUSY,
        "no refusal code exists that old clients parse"
    );
    assert_eq!(state.opened.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn view_only_comes_from_the_policy_or_the_device_permission() {
    let policy = AdmissionPolicy::from_config(&test_config());
    let allowed = authorize_viewer(peer(), policy, None, &FakePrompter::control())
        .await
        .expect("served");
    assert!(!allowed.view_only());
    assert!(allowed.control_allowed(Instant::now()));

    let mut view_only_policy = AdmissionPolicy::from_config(&test_config());
    view_only_policy.view_only = true;
    let watch_only = authorize_viewer(peer(), view_only_policy, None, &FakePrompter::control())
        .await
        .expect("served");
    assert!(watch_only.view_only());
    assert!(!watch_only.control_allowed(Instant::now()));

    // A trusted device without the control permission arrives with
    // `force_view_only`, which the consent answer must not undo.
    let mut consent_policy = AdmissionPolicy::from_config(&test_config());
    consent_policy.require_consent = true;
    let mut device_view_only =
        authorize_viewer(peer(), consent_policy, None, &FakePrompter::control())
            .await
            .expect("served");
    device_view_only.force_view_only();
    assert!(device_view_only.view_only());
}

#[test]
fn one_off_viewers_get_control_after_ten_seconds() {
    let start = Instant::now();
    let mut access = ViewerAccess::new(false, start);
    access.mark_one_off();
    access.delay_control_at(start, ONE_OFF_CONTROL_DELAY);

    assert_eq!(access.control_after(), start + Duration::from_secs(10));
    assert!(!access.control_allowed(start), "control is blocked at once");
    assert!(!access.control_allowed(start + Duration::from_millis(9_999)));
    assert!(access.control_allowed(start + Duration::from_secs(10)));
    assert!(
        !access.view_only(),
        "the delay is a timer, not a watch-only flag"
    );

    // A one-off viewer the host person only allowed to watch never gains
    // control, however long the session runs.
    let mut watch_only = ViewerAccess::new(true, start);
    watch_only.mark_one_off();
    watch_only.delay_control_at(start, ONE_OFF_CONTROL_DELAY);
    assert!(!watch_only.control_allowed(start + Duration::from_hours(1)));
}

#[test]
fn control_messages_retarget_the_encoder_within_the_host_limits() {
    let state = Arc::new(FakeState::default());
    let mut capture = FakeCapture(Arc::clone(&state));
    let mut target = EncoderTarget::new(1280, 720, 8_000_000, 30);
    let limits = ControlLimits {
        fps: 60,
        bitrate_kbps: 50_000,
    };

    handle_control(
        ControlEvent {
            command: CONTROL_REQUEST_KEYFRAME,
            value: 0,
        },
        Some(&mut capture),
        &mut target,
        None,
        limits,
    );
    assert_eq!(state.keyframes.load(Ordering::Relaxed), 1);

    // Below the 1000 kbps floor.
    handle_control(
        ControlEvent {
            command: CONTROL_SET_BITRATE,
            value: 200,
        },
        Some(&mut capture),
        &mut target,
        None,
        limits,
    );
    assert_eq!(target.bitrate_bps(), 1_000_000);
    assert_eq!(state.bitrate_bps.load(Ordering::Relaxed), 1_000_000);

    // Above the host's ceiling.
    handle_control(
        ControlEvent {
            command: CONTROL_SET_BITRATE,
            value: 60_000,
        },
        Some(&mut capture),
        &mut target,
        None,
        limits,
    );
    assert_eq!(target.bitrate_bps(), 50_000_000);
    assert_eq!(state.bitrate_bps.load(Ordering::Relaxed), 50_000_000);

    // Frame rate is clamped to the protocol range, not the host ceiling: the
    // encoder decides what it can sustain.
    handle_control(
        ControlEvent {
            command: CONTROL_SET_FPS,
            value: 300,
        },
        Some(&mut capture),
        &mut target,
        None,
        limits,
    );
    assert_eq!(target.fps(), 240);
    assert_eq!(state.fps.load(Ordering::Relaxed), 240);

    handle_control(
        ControlEvent {
            command: CONTROL_SET_FPS,
            value: 0,
        },
        Some(&mut capture),
        &mut target,
        None,
        limits,
    );
    assert_eq!(target.fps(), 1);

    // Commands the session loop owns are ignored here.
    handle_control(
        ControlEvent {
            command: oyna_protocol::CONTROL_AUDIO,
            value: 1,
        },
        None,
        &mut target,
        None,
        limits,
    );
    assert_eq!(state.keyframes.load(Ordering::Relaxed), 1);
}

struct WaitingAudio(Mutex<std::sync::mpsc::Receiver<()>>);
impl crate::backend::AudioSource for WaitingAudio {
    fn opus_available(&self) -> bool {
        false
    }
    fn start(
        &self,
        _: crate::backend::AudioConfig,
    ) -> Result<Box<dyn crate::backend::AudioHandle>, String> {
        self.0
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .expect("video released audio");
        Err("no audio".into())
    }
}

#[tokio::test]
async fn only_encrypted_non_one_off_sessions_prepare_metadata_before_hello() {
    for (encrypted, one_off, expected) in [(false, false, 0), (true, true, 0), (true, false, 1)] {
        let state = Arc::new(FakeState::default());
        let backends = test_backends(&state, FakePrompter::control());
        let (client, host_side) = tokio::io::duplex(1024);
        let config = test_config();
        let mut access = ViewerAccess::new(true, Instant::now());
        if one_off {
            access.mark_one_off();
        }
        let server = crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            access,
            MediaKeys {
                token: encrypted.then_some(&[1_u8; 32]),
                ..MediaKeys::default()
            },
            None,
        );
        // Poll up to the pending greeting read without relying on timers.
        tokio::pin!(server);
        tokio::select! {
            biased;
            result = &mut server => panic!("session finished without a greeting: {result:?}"),
            () = std::future::ready(()) => {}
        }
        assert_eq!(state.prepared_displays.load(Ordering::Relaxed), expected);
        assert_eq!(state.opened.load(Ordering::Relaxed), 0);
        drop(client);
        assert!(server.await.is_err());
        assert_eq!(state.opened.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn ack_and_first_encode_do_not_wait_for_the_display_refresh_probe() {
    let (release, probe) = std::sync::mpsc::channel();
    let state = Arc::new(FakeState {
        finish_refresh: Some(Mutex::new(probe)),
        immediate_frame: Some(tokio::sync::Notify::new()),
        ..FakeState::default()
    });
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            tokio::io::BufStream::new(host_side),
            peer(),
            &test_config(),
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });
    client.write_all(&hello_packet()).await.unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    tokio::time::timeout(
        Duration::from_secs(5),
        state.immediate_frame.as_ref().unwrap().notified(),
    )
    .await
    .expect("first picture can encode before the display ceiling is known");
    release.send(120).unwrap();
    let (kind, caps) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&caps).unwrap()["maxFps"],
        120
    );
    assert_eq!(next_packet(&mut client).await.0, oyna_protocol::TYPE_VIDEO);
    drop(client);
    let _ = server.await.unwrap();
}

#[tokio::test]
async fn capture_overlaps_audio_but_tcp_video_follows_capabilities() {
    let (finish_open, wait_for_video) = std::sync::mpsc::channel();
    let state = Arc::new(FakeState {
        finish_open: Some(Mutex::new(wait_for_video)),
        immediate_frame: Some(tokio::sync::Notify::new()),
        ..FakeState::default()
    });
    let (release, wait) = std::sync::mpsc::channel();
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.audio = Some(Arc::new(WaitingAudio(Mutex::new(wait))));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            // A quiet screen can have just one packet. The ACK and the
            // first keyframe must each make it through a buffered writer.
            tokio::io::BufStream::new(host_side),
            peer(),
            &test_config(),
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });
    client.write_all(&hello_packet()).await.unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    tokio::time::timeout(
        Duration::from_secs(5),
        state.immediate_frame.as_ref().unwrap().notified(),
    )
    .await
    .expect("first frame encoded while audio is blocked");
    release.send(()).unwrap();
    let (kind, caps) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    assert_eq!(next_packet(&mut client).await.0, oyna_protocol::TYPE_VIDEO);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&caps).unwrap()["audio"],
        false
    );
    finish_open.send(()).expect("capture still opening");
    drop(client);
    let _ = server.await.expect("session exited on client EOF");
}

#[tokio::test]
async fn session_answers_hello_and_applies_control() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    let (kind, ack) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_ACK);
    assert_eq!(ack[0], 0, "accepted");
    assert_eq!(ack[1], Codec::H264.wire_id());
    // 1280x720 requested, even and within the fake display.
    assert_eq!(u16::from_be_bytes([ack[2], ack[3]]), 1280);
    assert_eq!(u16::from_be_bytes([ack[4], ack[5]]), 720);

    // Capabilities: no audio backend in this host, so audio is off.
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert_eq!(json["displays"][0]["width"], 1920);
    assert_eq!(json["displays"][0]["height"], 1080);
    assert_eq!(json["audio"], false);
    assert_eq!(json["audioCodecs"], serde_json::json!([]));
    assert_eq!(state.opened.load(Ordering::Relaxed), 1, "capture started");

    // A capabilities request is answered with the same document.
    client
        .write_all(&control(CONTROL_REQUEST_CAPABILITIES, 0))
        .await
        .expect("control");
    let (kind, again) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    assert_eq!(again, payload);

    // Retarget controls reach the capture handle.
    client
        .write_all(&control(CONTROL_REQUEST_KEYFRAME, 0))
        .await
        .expect("control");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;
    // One IDR when the session opened, one for the viewer's request.
    assert_eq!(state.keyframes.load(Ordering::Relaxed), 2);

    client
        .write_all(&control(CONTROL_SET_FPS, 30))
        .await
        .expect("control");
    client.write_all(&ping_packet(2)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(state.fps.load(Ordering::Relaxed), 30);

    // Input is converted to the injector's button convention and reaches the
    // sink once the viewer may control the host.
    client
        .write_all(&mouse_packet(100, 200, 2, 0, 0, 0))
        .await
        .expect("mouse");
    client.write_all(&ping_packet(3)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(
        state.pointers.lock().expect("pointers").as_slice(),
        &[(4, 100, 200)]
    );

    drop(client);
    let result = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("session ends")
        .expect("no panic");
    assert!(result.is_err(), "a closed connection is a session error");
    assert!(state.stopped.load(Ordering::Relaxed), "capture stopped");
    assert!(state.released.load(Ordering::Relaxed), "input released");
}

#[tokio::test]
async fn a_refresh_match_hello_caps_fps_to_the_panel() {
    // Plan 09-M5 parity: hello flag bit 0 asks the host to raise the display
    // refresh rate; when the panel tops out lower, the stream is capped there
    // instead of duplicating frames.
    let state = Arc::new(FakeState::default());
    state.match_rate.store(60, Ordering::Relaxed);
    let mut config = test_config();
    config.fps = 144;
    let config = Arc::new(config);
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: HELLO_FLAG_MATCH_REFRESH,
        width: 1280,
        height: 720,
        fps: 120,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client
        .write_all(&packet(TYPE_HELLO, 0, &hello.encode_payload()))
        .await
        .expect("hello with match-refresh");
    let (kind, ack) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_ACK);
    read_kind(&mut client, TYPE_CAPABILITIES).await;
    assert_eq!(ack[0], 0, "accepted");
    assert_eq!(
        state.fps.load(Ordering::Relaxed),
        60,
        "the stream is capped at the panel's real rate"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn without_the_refresh_flag_the_requested_fps_stands() {
    let state = Arc::new(FakeState::default());
    state.match_rate.store(60, Ordering::Relaxed);
    let mut config = test_config();
    config.fps = 144;
    let config = Arc::new(config);
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: 0,
        width: 1280,
        height: 720,
        fps: 120,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client
        .write_all(&packet(TYPE_HELLO, 0, &hello.encode_payload()))
        .await
        .expect("hello without the flag");
    let (kind, _) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_ACK);
    read_kind(&mut client, TYPE_CAPABILITIES).await;
    assert_eq!(
        state.fps.load(Ordering::Relaxed),
        120,
        "a viewer that did not ask keeps its requested rate"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

/// How many keyframes a flood of requests from `access` causes at once, and
/// after the held ones came due.
async fn keyframes_from_a_flood(access: ViewerAccess) -> (usize, usize) {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            access,
            MediaKeys::default(),
            None,
        )
        .await
    });
    client.write_all(&hello_packet()).await.expect("hello");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;
    let before = state.keyframes.load(Ordering::Relaxed);

    for _ in 0..20 {
        client
            .write_all(&control(CONTROL_REQUEST_KEYFRAME, 0))
            .await
            .expect("keyframe");
    }
    client.write_all(&ping_packet(2)).await.expect("ping");
    sync(&mut client).await;
    let at_once = state.keyframes.load(Ordering::Relaxed) - before;
    tokio::time::sleep(crate::control::LIMITED_KEYFRAME_INTERVAL * 3).await;
    let settled = state.keyframes.load(Ordering::Relaxed) - before;

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    (at_once, settled)
}

#[tokio::test]
async fn every_viewer_without_control_gets_rate_limited_keyframes() {
    let now = Instant::now();
    let mut waiting = ViewerAccess::new(false, now);
    waiting.mark_one_off();
    waiting.delay_control_at(now, ONE_OFF_CONTROL_DELAY);
    let mut controller = ViewerAccess::new(false, now);
    controller.mark_controller_only();

    let (watching, waiting, controller, controlling) = tokio::join!(
        keyframes_from_a_flood(ViewerAccess::new(true, now)),
        keyframes_from_a_flood(waiting),
        keyframes_from_a_flood(controller),
        keyframes_from_a_flood(ViewerAccess::new(false, now)),
    );
    assert_eq!(watching, (1, 2), "watch-only");
    assert_eq!(waiting, (1, 2), "one-off visitor before its delay ends");
    assert_eq!(controller, (1, 2), "controller-only guest");
    assert_eq!(controlling, (20, 20), "control is not limited");
}

#[tokio::test]
async fn a_view_only_session_ignores_input_and_clipboard() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(true, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    let _ = next_packet(&mut client).await;
    let _ = next_packet(&mut client).await;

    client
        .write_all(&mouse_packet(10, 20, 1, 0, 0, 0))
        .await
        .expect("mouse");
    client
        .write_all(&oyna_protocol::key_packet(true, 0x61))
        .await
        .expect("key");
    client
        .write_all(&control(oyna_protocol::CONTROL_CLIPBOARD_READ, 0))
        .await
        .expect("clipboard read");
    client
        .write_all(&oyna_protocol::clipboard_packet("secret"))
        .await
        .expect("clipboard write");
    // SEC3: control-driven actions are refused too, not just input and the
    // clipboard. A watch-only viewer must not retarget the encoder or switch
    // the audio stream on. It may ask for a keyframe, to repair its picture.
    let keyframes = state.keyframes.load(Ordering::Relaxed);
    let bitrate_bps = state.bitrate_bps.load(Ordering::Relaxed);
    let fps = state.fps.load(Ordering::Relaxed);
    client
        .write_all(&control(CONTROL_REQUEST_KEYFRAME, 0))
        .await
        .expect("keyframe");
    client
        .write_all(&control(CONTROL_SET_BITRATE, 1_000))
        .await
        .expect("bitrate");
    client
        .write_all(&control(CONTROL_SET_FPS, 15))
        .await
        .expect("fps");
    client
        .write_all(&control(oyna_protocol::CONTROL_AUDIO, 1))
        .await
        .expect("audio");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    assert!(state.pointers.lock().expect("pointers").is_empty());
    assert!(state.keys.lock().expect("keys").is_empty());
    assert!(
        state.clipboard.lock().expect("clipboard").is_empty(),
        "a watch-only viewer must not change the host clipboard"
    );
    assert_eq!(
        state.keyframes.load(Ordering::Relaxed),
        keyframes + 1,
        "a watch-only viewer may repair its picture"
    );
    assert_eq!(
        state.bitrate_bps.load(Ordering::Relaxed),
        bitrate_bps,
        "a watch-only viewer must not retarget the bitrate"
    );
    assert_eq!(
        state.fps.load(Ordering::Relaxed),
        fps,
        "a watch-only viewer must not retarget the frame rate"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

// --- File transfer (plan 06, section C) ------------------------------------

/// Starts a session and returns the client side plus the server task.
fn spawn_file_session(
    state: &Arc<FakeState>,
    files: &Arc<FakeFiles>,
    access: ViewerAccess,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    spawn_file_session_with(state, files, access, Arc::new(NoopObserver))
}

/// [`spawn_file_session`] with an observer that records the notification.
fn spawn_file_session_with(
    state: &Arc<FakeState>,
    files: &Arc<FakeFiles>,
    access: ViewerAccess,
    observer: Arc<dyn crate::observer::HostObserver>,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    spawn_file_session_prompted(state, files, access, FakePrompter::control(), observer)
}

/// [`spawn_file_session`] with a chosen prompter, for the visitor prompt.
fn spawn_file_session_prompted(
    state: &Arc<FakeState>,
    files: &Arc<FakeFiles>,
    access: ViewerAccess,
    prompter: FakePrompter,
    observer: Arc<dyn crate::observer::HostObserver>,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends_with_files(state, prompter, files, observer));
    let (client, host_side) = tokio::io::duplex(256 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            access,
            MediaKeys::default(),
            None,
        )
        .await
    });
    (client, server)
}

fn permuted_offer(id: u32, files: &[(&str, u64)]) -> Vec<u8> {
    let total = files.iter().map(|(_, size)| size).sum();
    let offer = FileOffer {
        transfer_id: id,
        file_count: u16::try_from(files.len()).expect("fits"),
        total_bytes: total,
        files: files
            .iter()
            .map(|(name, size)| OfferedFile {
                size: *size,
                name: (*name).to_string(),
            })
            .collect(),
    };
    oyna_protocol::packet(TYPE_FILE_OFFER, 0, &offer.encode().expect("encode"))
}

/// Sends `bytes` as fixed-size chunks; the caller reads the host's answers.
async fn send_file<S>(client: &mut S, id: u32, index: u16, bytes: &[u8])
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    for (n, chunk) in bytes.chunks(16_384).enumerate() {
        let payload = FileData::encode(id, index, (n * 16_384) as u64, chunk).expect("encode");
        client
            .write_all(&oyna_protocol::packet(TYPE_FILE_DATA, 0, &payload))
            .await
            .expect("file data");
    }
}

#[tokio::test]
async fn a_permitted_viewer_sends_a_file_over_the_session() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let observer = Arc::new(RecordingObserver::default());
    let mut access = ViewerAccess::new(false, Instant::now());
    access.grant_files();
    let (mut client, server) =
        spawn_file_session_with(&state, &files, access, Arc::clone(&observer) as Arc<_>);

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert_eq!(json["files"]["version"], 1, "{json}");
    assert_eq!(json["files"]["chunk"], 16_384);
    assert_eq!(json["files"]["window"], 1_048_576);
    assert_eq!(json["files"]["maxFiles"], 256);

    let body = b"a whole file over the wire".to_vec();
    client
        .write_all(&permuted_offer(
            0x0102_0304,
            &[("notes.txt", body.len() as u64)],
        ))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    let reply = FileReply::decode(&payload).expect("reply");
    assert_eq!(reply.status, ReplyStatus::Accepted.wire_id());
    assert_eq!(reply.credit, 1_048_576);

    // One chunk, then the host answers with a credit and the completion.
    send_file(&mut client, 0x0102_0304, 0, &body).await;
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_CREDIT, "credit returns the written bytes");
    assert_eq!(
        oyna_protocol::files::codec::decode_credit(&payload),
        Ok((0x0102_0304, body.len() as u32))
    );
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_DONE);
    let done = FileDone::decode(&payload).expect("done");
    assert_eq!(done.status, 0);
    assert_eq!(done.saved_count, 1);

    let saved = files
        .files
        .lock()
        .expect("files")
        .get("notes.txt")
        .cloned()
        .expect("saved");
    assert_eq!(saved, body);
    // The shell is told the saved names, so it can offer "Show in Finder".
    assert_eq!(
        observer.received.lock().expect("observer").as_slice(),
        &[(1, vec!["notes.txt".to_string()])]
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_trusted_viewer_with_files_is_not_prompted() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut access = ViewerAccess::new(false, Instant::now());
    access.grant_files();
    let (mut client, server) = spawn_file_session_prompted(
        &state,
        &files,
        access,
        FakePrompter::files(true, Arc::clone(&prompts)),
        Arc::new(NoopObserver),
    );

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let _ = next_packet(&mut client).await;
    client
        .write_all(&permuted_offer(0x0A0B, &[("notes.txt", 5)]))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    assert_eq!(
        FileReply::decode(&payload).expect("reply").status,
        ReplyStatus::Accepted.wire_id()
    );
    assert!(
        prompts.lock().expect("prompts").is_empty(),
        "a trusted device with the files permission never prompts"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[test]
fn one_off_control_never_grants_clipboard() {
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";
    for visitor in [true, false] {
        let state = Arc::new(FakeState {
            pictures: true,
            clipboard: Mutex::new("host".into()),
            ..FakeState::default()
        });
        // Drop the runtime before checking the clipboard so any blocking picture write has finished.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let start = Instant::now()
                    .checked_sub(ONE_OFF_CONTROL_DELAY + Duration::from_secs(1))
                    .unwrap();
                let mut access = ViewerAccess::new(false, start);
                if visitor {
                    access.mark_one_off();
                    access.delay_control_at(start, ONE_OFF_CONTROL_DELAY);
                }
                let (mut client, server) = spawn_file_session(&state, &Arc::default(), access);
                client.write_all(&hello_packet()).await.unwrap();
                assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
                let (kind, payload) = next_packet(&mut client).await;
                assert_eq!(kind, TYPE_CAPABILITIES);
                let caps: serde_json::Value = serde_json::from_slice(&payload).unwrap();

                for packet in [
                    control(oyna_protocol::CONTROL_CLIPBOARD_READ, 0),
                    oyna_protocol::clipboard_packet("visitor"),
                    oyna_protocol::clipboard_picture_packet(png, 0).unwrap(),
                    oyna_protocol::key_packet(true, 0x61),
                    ping_packet(1),
                ] {
                    client.write_all(&packet).await.unwrap();
                }
                if !visitor {
                    let (kind, text) = next_packet(&mut client).await;
                    assert_eq!(kind, oyna_protocol::TYPE_CLIPBOARD);
                    assert_eq!(text, b"host");
                }
                assert_eq!(next_packet(&mut client).await.0, TYPE_PONG);
                assert_eq!(*state.keys.lock().unwrap(), [(true, 0x61)]);
                assert_eq!(caps.get("clipboardPictures").is_some(), !visitor);
                assert!(caps.get("clipboardSync").is_none());
                drop(client);
                let _ = server.await.unwrap();
            });
        assert_eq!(
            *state.clipboard.lock().unwrap(),
            if visitor { "host" } else { "visitor" }
        );
        assert_eq!(
            state.picture.lock().unwrap().as_slice(),
            if visitor { &[][..] } else { png.as_slice() }
        );
    }
}

#[tokio::test]
async fn a_one_off_visitor_is_asked_before_every_file_transfer() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut access = ViewerAccess::new(false, Instant::now());
    access.mark_one_off();
    let (mut client, server) = spawn_file_session_prompted(
        &state,
        &files,
        access,
        FakePrompter::files(true, Arc::clone(&prompts)),
        Arc::new(NoopObserver),
    );

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert_eq!(json["files"]["version"], 1, "a visitor may ask: {json}");

    let first = b"hello";
    let second = b"world";
    client
        .write_all(&permuted_offer(
            0x0A0B,
            &[("setup.exe", 5), ("notes.txt", 5)],
        ))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    assert_eq!(
        FileReply::decode(&payload).expect("reply").status,
        ReplyStatus::Accepted.wire_id()
    );
    {
        let recorded = prompts.lock().expect("prompts");
        assert_eq!(recorded.len(), 1, "one prompt per transfer");
        assert_eq!(recorded[0].len(), 2);
        assert_eq!(recorded[0][0].name, "setup.exe");
        assert_eq!(
            recorded[0][0].risk,
            Some(oyna_protocol::files::RiskKind::Executable)
        );
        assert_eq!(recorded[0][1].name, "notes.txt");
        assert_eq!(recorded[0][1].risk, None);
    }

    send_file(&mut client, 0x0A0B, 0, first).await;
    send_file(&mut client, 0x0A0B, 1, second).await;
    loop {
        let (kind, _) = next_packet(&mut client).await;
        if kind == TYPE_FILE_DONE {
            break;
        }
    }

    // A second transfer asks again: the answer is per transfer, not per session.
    client
        .write_all(&permuted_offer(0x0A0C, &[("notes.txt", 5)]))
        .await
        .expect("offer");
    let (kind, _) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    assert_eq!(prompts.lock().expect("prompts").len(), 2);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_declined_visitor_transfer_is_declined() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut access = ViewerAccess::new(false, Instant::now());
    access.mark_one_off();
    let (mut client, server) = spawn_file_session_prompted(
        &state,
        &files,
        access,
        FakePrompter::files(false, Arc::clone(&prompts)),
        Arc::new(NoopObserver),
    );

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let _ = next_packet(&mut client).await;

    client
        .write_all(&permuted_offer(0x0A0D, &[("setup.exe", 5)]))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    let reply = FileReply::decode(&payload).expect("reply");
    assert_eq!(reply.transfer_id, 0x0A0D);
    // The device may send files; the person said no to this transfer.
    assert_eq!(reply.status, ReplyStatus::Declined.wire_id());
    assert_eq!(prompts.lock().expect("prompts").len(), 1);
    assert!(files.files.lock().expect("files").is_empty());

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_watch_only_viewer_is_not_offered_files_and_cannot_write() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    // Even with the device permission, watch-only wins.
    let mut access = ViewerAccess::new(true, Instant::now());
    access.grant_files();
    let (mut client, server) = spawn_file_session(&state, &files, access);

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert!(json.get("files").is_none(), "no files capability: {json}");

    client
        .write_all(&permuted_offer(7, &[("notes.txt", 5)]))
        .await
        .expect("offer");
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_FILE_REPLY);
    let reply = FileReply::decode(&payload).expect("reply");
    assert_eq!(reply.transfer_id, 7);
    assert_eq!(reply.status, ReplyStatus::NoPermission.wire_id());

    // Data sent anyway is ignored: nothing was opened and no reply comes back
    // before the pong we use as a barrier.
    let payload = FileData::encode(7, 0, 0, b"hello").expect("encode");
    client
        .write_all(&oyna_protocol::packet(TYPE_FILE_DATA, 0, &payload))
        .await
        .expect("file data");
    client.write_all(&ping_packet(1)).await.expect("ping");
    let (kind, _) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_PONG, "no file packet is answered");

    assert_eq!(files.openings.load(Ordering::Relaxed), 0);
    assert!(files.files.lock().expect("files").is_empty());

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_viewer_without_the_file_permission_gets_no_capability() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    // The device session without `Permissions::FILES`: control, no files.
    let (mut client, server) =
        spawn_file_session(&state, &files, ViewerAccess::new(false, Instant::now()));

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let (_, payload) = next_packet(&mut client).await;
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert!(json.get("files").is_none(), "{json}");

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn hostile_names_are_refused_before_the_sink_sees_them() {
    for name in [
        "../../etc/passwd",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "..",
        ".hidden",
        "a\0b",
    ] {
        let state = Arc::new(FakeState::default());
        let files = Arc::new(FakeFiles::default());
        let mut access = ViewerAccess::new(false, Instant::now());
        access.grant_files();
        let (mut client, server) = spawn_file_session(&state, &files, access);
        client.write_all(&hello_packet()).await.expect("hello");
        let _ = next_packet(&mut client).await;
        let _ = next_packet(&mut client).await;

        client
            .write_all(&permuted_offer(9, &[(name, 1)]))
            .await
            .expect("offer");
        let (kind, payload) = next_packet(&mut client).await;
        assert_eq!(kind, TYPE_FILE_REPLY, "{name:?}");
        assert_eq!(
            FileReply::decode(&payload).expect("reply").status,
            ReplyStatus::BadName.wire_id(),
            "{name:?}"
        );
        assert_eq!(files.openings.load(Ordering::Relaxed), 0, "{name:?}");
        assert_eq!(files.aborts.load(Ordering::Relaxed), 0, "{name:?}");
        assert!(files.files.lock().expect("files").is_empty(), "{name:?}");

        drop(client);
        let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    }
}

#[tokio::test]
async fn a_second_offer_while_receiving_is_busy() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let mut access = ViewerAccess::new(false, Instant::now());
    access.grant_files();
    let (mut client, server) = spawn_file_session(&state, &files, access);
    client.write_all(&hello_packet()).await.expect("hello");
    let _ = next_packet(&mut client).await;
    let _ = next_packet(&mut client).await;

    client
        .write_all(&permuted_offer(1, &[("a.bin", 20)]))
        .await
        .expect("offer");
    let reply = FileReply::decode(&next_packet(&mut client).await.1).expect("reply");
    assert_eq!(reply.status, ReplyStatus::Accepted.wire_id());

    client
        .write_all(&permuted_offer(2, &[("b.bin", 20)]))
        .await
        .expect("offer");
    let reply = FileReply::decode(&next_packet(&mut client).await.1).expect("reply");
    assert_eq!(reply.transfer_id, 2);
    assert_eq!(reply.status, ReplyStatus::Busy.wire_id());

    // The session ends mid-transfer: the partial is aborted.
    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
    assert_eq!(files.aborts.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn a_cancel_from_the_viewer_cleans_up() {
    let state = Arc::new(FakeState::default());
    let files = Arc::new(FakeFiles::default());
    let mut access = ViewerAccess::new(false, Instant::now());
    access.grant_files();
    let (mut client, server) = spawn_file_session(&state, &files, access);
    client.write_all(&hello_packet()).await.expect("hello");
    let _ = next_packet(&mut client).await;
    let _ = next_packet(&mut client).await;

    client
        .write_all(&permuted_offer(3, &[("a.bin", 20)]))
        .await
        .expect("offer");
    let _ = next_packet(&mut client).await;
    let payload = FileData::encode(3, 0, 0, b"abc").expect("encode");
    client
        .write_all(&oyna_protocol::packet(TYPE_FILE_DATA, 0, &payload))
        .await
        .expect("data");
    client
        .write_all(&oyna_protocol::packet(
            TYPE_FILE_CANCEL,
            0,
            &oyna_protocol::files::codec::cancel_payload(3, oyna_protocol::CancelReason::User),
        ))
        .await
        .expect("cancel");
    client.write_all(&ping_packet(1)).await.expect("ping");
    while next_packet(&mut client).await.0 != TYPE_PONG {}
    assert_eq!(files.aborts.load(Ordering::Relaxed), 1);
    assert!(files.files.lock().expect("files").is_empty());

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

// --- Multiple displays (plan 16, MD2) --------------------------------------

/// The fixed secrets a test session uses for streams 1..3.
const TEST_STREAM_SECRETS: crate::streams::StreamSecrets = crate::streams::StreamSecrets::new(
    [[0x11; 32], [0x22; 32], [0x33; 32]],
    [[0xA1; 16], [0xB2; 16], [0xC3; 16]],
);

/// What the fake pipeline backend saw.
#[derive(Debug, Default)]
struct PipelineState {
    /// `(display, fps, bitrate)` for every `open`.
    opened: Mutex<Vec<(usize, u32, u32)>>,
    /// `(display, bitrate)` for every bitrate latch after open.
    latched_bitrates: Mutex<Vec<(usize, u32)>>,
    /// `(display, fps)` for every frame-rate latch after open.
    latched_fps: Mutex<Vec<(usize, u32)>>,
    /// How many displays are attached; lowering it makes one disappear.
    alive: AtomicUsize,
    stopped: AtomicUsize,
}

impl PipelineState {
    /// Four displays: stream 0 can take 0 and three extras fit.
    fn with_displays(alive: usize) -> Arc<Self> {
        Arc::new(Self {
            alive: AtomicUsize::new(alive),
            ..Self::default()
        })
    }

    fn opened_displays(&self) -> Vec<usize> {
        self.opened
            .lock()
            .map_or_default(|opened| opened.iter().map(|(display, _, _)| *display).collect())
    }

    fn last_fps(&self, display: usize) -> Option<u32> {
        self.latched_fps
            .lock()
            .ok()
            .and_then(|latch| {
                latch
                    .iter()
                    .rev()
                    .find(|(seen, _)| *seen == display)
                    .map(|(_, fps)| *fps)
            })
            .or_else(|| {
                self.opened.lock().ok().and_then(|opened| {
                    opened
                        .iter()
                        .rev()
                        .find(|(seen, _, _)| *seen == display)
                        .map(|(_, fps, _)| *fps)
                })
            })
    }

    fn last_bitrate(&self, display: usize) -> Option<u32> {
        self.latched_bitrates
            .lock()
            .ok()
            .and_then(|latch| {
                latch
                    .iter()
                    .rev()
                    .find(|(seen, _)| *seen == display)
                    .map(|(_, bitrate)| *bitrate)
            })
            .or_else(|| {
                self.opened.lock().ok().and_then(|opened| {
                    opened
                        .iter()
                        .rev()
                        .find(|(seen, _, _)| *seen == display)
                        .map(|(_, _, bitrate)| *bitrate)
                })
            })
    }
}

/// A display source with several fake displays and a pipeline that emits
/// frames, so a session test can see two independent streams on the wire.
struct PipelineDisplay(Arc<PipelineState>);

impl DisplaySource for PipelineDisplay {
    fn codecs(&self) -> CodecSet {
        CodecSet::EMPTY.with(Codec::H264)
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        if index < self.0.alive.load(Ordering::Relaxed) {
            Ok(DisplayInfo {
                index,
                width: 1280,
                height: 720,
            })
        } else {
            Err(format!("no display {index}"))
        }
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, String> {
        let alive = self.0.alive.load(Ordering::Relaxed);
        Ok((0..alive)
            .map(|index| DisplayInfo {
                index,
                width: 1280,
                height: 720,
            })
            .collect())
    }

    fn supports_multi_display(&self) -> bool {
        true
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        if let Ok(mut opened) = self.0.opened.lock() {
            opened.push((config.display_index, config.fps, config.bitrate_bps));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let display = config.display_index;
        let join = std::thread::spawn(move || {
            let mut pts_us = 0u64;
            let mut index = 0u64;
            while !thread_stop.load(Ordering::Relaxed) && index < 100 {
                let keyframe = index == 0;
                sink.on_encoded(EncodedFrame {
                    data: keyframe_bytes(keyframe),
                    keyframe,
                    pts_us,
                    capture_host_us: pts_us,
                    send_host_us: pts_us,
                });
                pts_us = pts_us.saturating_add(10_000);
                index += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        Ok(Box::new(PipelineCapture {
            display,
            state: Arc::clone(&self.0),
            stop,
            join: Some(join),
        }))
    }
}

/// The keyframe bytes with a fresh name so the borrow in `open` stays obvious.
fn keyframe_bytes(keyframe: bool) -> &'static [u8] {
    if keyframe {
        &[0, 0, 0, 1, 0x65, 0x88, 0x84]
    } else {
        &[0, 0, 0, 1, 0x41, 0x9A]
    }
}

struct PipelineCapture {
    display: usize,
    state: Arc<PipelineState>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl CaptureHandle for PipelineCapture {
    fn reconfigure(&mut self, target: CaptureTarget) {
        self.set_bitrate_bps(target.bitrate_bps);
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        if let Ok(mut latch) = self.state.latched_bitrates.lock() {
            latch.push((self.display, bitrate_bps));
        }
    }

    fn set_fps(&mut self, fps: u32) {
        if let Ok(mut latch) = self.state.latched_fps.lock() {
            latch.push((self.display, fps));
        }
    }

    fn request_keyframe(&mut self) {}

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            if join.join().is_err() {
                // The fake thread has no fallible work; a panic is a test bug.
            }
            self.state.stopped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for PipelineCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts a session with the multi-display backend.
fn spawn_display_session(
    state: &Arc<PipelineState>,
    access: ViewerAccess,
    config: EngineConfig,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
    Arc<PipelineState>,
) {
    spawn_display_session_with(state, access, config, None, None)
}

/// Like [`spawn_display_session`], with a display selector the test supplies.
fn spawn_display_session_with(
    state: &Arc<PipelineState>,
    access: ViewerAccess,
    config: EngineConfig,
    display_selector: Option<Arc<dyn crate::backend::DisplaySelector>>,
    cursor: Option<Arc<dyn CursorSource>>,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
    Arc<PipelineState>,
) {
    let backends = Arc::new(Backends {
        display: Arc::new(PipelineDisplay(Arc::clone(state))),
        input: Arc::new(FakeInput(Arc::new(FakeState::default()))),
        gamepads: crate::no_gamepads(),
        audio: None,
        audio_mute: None,
        clipboard: Arc::new(FakeClipboard(Arc::new(FakeState::default()))),
        files: None,
        advertiser: None,
        clock: Arc::new(FakeClock::default()),
        prompter: Arc::new(FakePrompter::control()),
        observer: Arc::new(NoopObserver),
        power: None,
        wake: None,
        permissions: None,
        fullscreen: None,
        display_selector,
        cursor,
        drops: None,
        coordinator: None,
    });
    let config = Arc::new(config);
    let (client, host_side) = tokio::io::duplex(512 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            local_peer(),
            &config,
            &backends,
            access,
            MediaKeys {
                token: None,
                nonce: None,
                streams: Some(&TEST_STREAM_SECRETS),
            },
            None,
        )
        .await
    });
    (client, server, Arc::clone(state))
}

/// A selector that hands out one fixed monitor and records what it was asked.
#[derive(Debug, Default)]
struct FakeSelector {
    monitor: usize,
    asked: Mutex<Vec<ViewerScreen>>,
    fail: bool,
}

impl FakeSelector {
    fn asked(&self) -> Vec<ViewerScreen> {
        self.asked.lock().map_or_default(|asked| asked.clone())
    }
}

impl DisplaySelector for FakeSelector {
    fn select(&self, viewer: ViewerScreen) -> Result<Box<dyn DisplayLease>, String> {
        if let Ok(mut asked) = self.asked.lock() {
            asked.push(viewer);
        }
        if self.fail {
            return Err("no room for another display".to_string());
        }
        Ok(Box::new(FakeLease {
            monitor: self.monitor,
        }))
    }
}

/// The lease a [`FakeSelector`] hands out. Dropping it is the whole restore.
struct FakeLease {
    monitor: usize,
}

impl DisplayLease for FakeLease {
    fn monitor(&self) -> usize {
        self.monitor
    }
}

/// A cursor source the test can flip, for the auto-relative rule.
#[derive(Debug, Default)]
struct FakeCursor {
    state: Mutex<CursorState>,
}

impl FakeCursor {
    fn set(&self, visible: bool, clipped: bool) {
        if let Ok(mut state) = self.state.lock() {
            *state = CursorState { visible, clipped };
        }
    }
}

impl CursorSource for FakeCursor {
    fn cursor(&self) -> Option<CursorState> {
        self.state.lock().ok().map(|state| *state)
    }
}

/// A hello for a 1280x720@60 session at 8 Mbps.
fn stream_hello() -> Vec<u8> {
    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: 0,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    packet(TYPE_HELLO, 0, &hello.encode_payload())
}

fn stream_config() -> EngineConfig {
    let mut config = test_config();
    config.bitrate_kbps = 12_000;
    config.fps = 60;
    config
}

fn stream_open(stream_id: u8, display_id: u32, udp_port: u16) -> Vec<u8> {
    oyna_protocol::StreamOpen {
        stream_id,
        display_id,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 4_000,
        codec_mask: 1,
        udp_port,
    }
    .packet()
}

fn stream_close(stream_id: u8, reason: u8) -> Vec<u8> {
    oyna_protocol::StreamClose { stream_id, reason }.packet()
}

/// Reads packets until one of `kind` arrives, failing on a stall.
async fn read_kind<S>(stream: &mut S, kind: u8) -> Vec<u8>
where
    S: AsyncRead + Unpin,
{
    loop {
        let (seen, payload) = next_packet(stream).await;
        if seen == kind {
            return payload;
        }
    }
}

/// Reads one UDP frame on `socket` for the stream that `ack` announced.
async fn next_udp_frame(
    socket: &tokio::net::UdpSocket,
    ack: &oyna_protocol::StreamAck,
    stream_id: u8,
) -> Option<oyna_transport::CompletedFrame> {
    let (secret, nonce) = TEST_STREAM_SECRETS.get(stream_id).expect("test stream key");
    let mut receiver =
        oyna_transport::Receiver::with_session_keys(ack.opv2_session_id, secret, nonce)
            .expect("stream receiver");
    let mut buffer = vec![0u8; 65_536];
    for _ in 0..200 {
        let arrived = tokio::time::timeout(Duration::from_secs(2), socket.recv(&mut buffer)).await;
        let Ok(Ok(length)) = arrived else {
            return None;
        };
        match receiver.ingest_datagram(&buffer[..length], Instant::now()) {
            Ok(Some(frame)) => return Some(frame),
            Ok(None) => {}
            Err(error) => panic!("stream datagram did not parse: {error}"),
        }
    }
    None
}

#[tokio::test]
async fn two_display_streams_are_independent_pipelines_with_their_own_session_ids() {
    let state = PipelineState::with_displays(4);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );

    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    let capabilities = read_kind(&mut client, TYPE_CAPABILITIES).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("JSON");
    assert_eq!(
        json["multiDisplay"],
        serde_json::json!({"version": 1, "max": 3})
    );

    let socket_one = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp one");
    let socket_two = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp two");
    let port_one = socket_one.local_addr().expect("addr").port();
    let port_two = socket_two.local_addr().expect("addr").port();

    client
        .write_all(&stream_open(1, 1, port_one))
        .await
        .expect("open 1");
    let ack_one =
        oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("streamAck 1");
    assert_eq!(ack_one.stream_id, 1);
    assert_eq!(ack_one.status, 0);
    assert_eq!(ack_one.codec, Codec::H264.wire_id());
    assert_eq!((ack_one.width, ack_one.height), (1280, 720));
    assert_ne!(ack_one.opv2_session_id, 0);

    client
        .write_all(&stream_open(2, 2, port_two))
        .await
        .expect("open 2");
    let ack_two =
        oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("streamAck 2");
    assert_eq!(ack_two.status, 0);
    assert_ne!(
        ack_one.opv2_session_id, ack_two.opv2_session_id,
        "each stream gets its own OYN2 session"
    );

    // Each pipeline produces frames under its own session id, and a receiver
    // for the other stream's id does not accept them.
    let frame_one = next_udp_frame(&socket_one, &ack_one, 1)
        .await
        .expect("frames on stream 1");
    assert_ne!(
        frame_one.data,
        Vec::<u8>::new(),
        "stream 1 produced a frame"
    );
    let frame_two = next_udp_frame(&socket_two, &ack_two, 2)
        .await
        .expect("frames on stream 2");
    assert_ne!(
        frame_two.data,
        Vec::<u8>::new(),
        "stream 2 produced a frame"
    );

    // Two independent capture pipelines, on displays 1 and 2, plus stream 0.
    assert_eq!(state.opened_displays(), vec![0, 1, 2]);

    // The shared budget: stream 0 keeps half, the background stream is held at
    // 30 fps, and the focused (newest) stream has the larger extra share.
    let total = 8_000_000;
    assert!(state.last_bitrate(0).expect("stream 0") >= total / 2);
    assert_eq!(state.last_fps(1), Some(30));
    assert!(
        state.last_bitrate(1).expect("stream 1") < state.last_bitrate(2).expect("stream 2"),
        "the focused stream gets more than the background one"
    );

    // Closing one display stream stops only that pipeline and gives its room
    // to the rest.
    client
        .write_all(&stream_close(1, 0))
        .await
        .expect("close 1");
    client.write_all(&ping_packet(9)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(state.stopped.load(Ordering::Relaxed), 1);
    // The surviving extra stream got its room back: focused and no longer
    // capped at the background rate.
    assert_eq!(state.last_fps(2), Some(60));

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn stream_refusals_name_the_requested_stream_and_status() {
    let state = PipelineState::with_displays(4);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    read_kind(&mut client, TYPE_CAPABILITIES).await;

    // Unknown display: the host has four, asks for 7.
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp");
    let port = socket.local_addr().expect("addr").port();
    client
        .write_all(&stream_open(1, 7, port))
        .await
        .expect("unknown display");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.stream_id, 1);
    assert_eq!(ack.status, oyna_protocol::StreamStatus::NoDisplay as u8);
    assert_eq!(ack.opv2_session_id, 0);

    // A stream id the protocol refuses is still answered about that id.
    let mut bad = stream_open(1, 1, port);
    bad[oyna_protocol::HEADER_SIZE] = 0;
    client.write_all(&bad).await.expect("bad id");
    let payload = read_kind(&mut client, 32).await;
    assert_eq!(payload[0], 0, "the refusal echoes the requested id");
    assert_eq!(payload[1], oyna_protocol::StreamStatus::BadRequest as u8);

    // Codec mask with nothing the host encodes.
    let mut no_codec = stream_open(1, 1, port);
    no_codec[oyna_protocol::HEADER_SIZE + 15] = 0;
    client.write_all(&no_codec).await.expect("bad codec");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.status, oyna_protocol::StreamStatus::BadRequest as u8);

    // Fill every slot, then ask for one that is in use.
    let mut ports = Vec::new();
    for (stream_id, display_id) in [(1u8, 1u32), (2, 2), (3, 3)] {
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("udp");
        let port = socket.local_addr().expect("addr").port();
        ports.push((socket, port));
        client
            .write_all(&stream_open(stream_id, display_id, port))
            .await
            .expect("open");
        let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
        assert_eq!(ack.status, 0, "stream {stream_id} should start");
    }
    assert_eq!(state.opened_displays(), vec![0, 1, 2, 3]);
    let reused = stream_open(2, 2, ports[1].1);
    client.write_all(&reused).await.expect("reopen");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.stream_id, 2);
    assert_eq!(ack.status, oyna_protocol::StreamStatus::Busy as u8);
    // The same display through a different stream id is busy too.
    let duplicate = stream_open(1, 2, ports[0].1);
    client
        .write_all(&duplicate)
        .await
        .expect("duplicate display");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.stream_id, 1);
    assert_eq!(ack.status, oyna_protocol::StreamStatus::Busy as u8);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_game_that_takes_the_mouse_is_reported_to_the_viewer() {
    let state = PipelineState::with_displays(1);
    let cursor = Arc::new(FakeCursor::default());
    let (mut client, server, _state) = spawn_display_session_with(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
        None,
        Some(Arc::clone(&cursor) as Arc<dyn CursorSource>),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);

    // The host advertises the capability, so a viewer knows to wait for it.
    let capabilities = read_kind(&mut client, TYPE_CAPABILITIES).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("JSON");
    assert!(
        json.get("cursor").is_some(),
        "a host that can read its own cursor says so"
    );

    // The game takes the mouse: hidden and confined.
    cursor.set(false, true);
    let update = oyna_protocol::CursorUpdate::decode(&read_kind(&mut client, 26).await)
        .expect("cursorUpdate");
    assert!(
        update.captured(),
        "the viewer is told the game has the mouse"
    );

    // And gives it back.
    cursor.set(true, false);
    let update = oyna_protocol::CursorUpdate::decode(&read_kind(&mut client, 26).await)
        .expect("cursorUpdate");
    assert!(!update.captured(), "the viewer is told the mouse is back");

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_host_without_a_cursor_source_advertises_nothing() {
    let state = PipelineState::with_displays(1);
    let (mut client, server, _state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);

    let capabilities = read_kind(&mut client, TYPE_CAPABILITIES).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("JSON");
    assert!(
        json.get("cursor").is_none(),
        "a viewer must not wait for a cursorUpdate that will not come"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn the_viewers_screen_caps_the_frame_rate() {
    let state = PipelineState::with_displays(1);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    read_kind(&mut client, TYPE_CAPABILITIES).await;
    assert_eq!(
        state.last_fps(0),
        Some(60),
        "the session starts at the rate the hello asked for"
    );

    // The viewer says the screen showing the session is 30 Hz.
    let set_display = oyna_protocol::SetDisplay {
        display: oyna_protocol::DisplayCapability::fixed(30),
    };
    client
        .write_all(&set_display.packet())
        .await
        .expect("set display");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    assert_eq!(
        state.last_fps(0),
        Some(30),
        "a frame the screen cannot show is wasted, so the encoder follows it down"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_screen_faster_than_the_policy_cap_changes_nothing() {
    let state = PipelineState::with_displays(1);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);

    // 240 Hz, against a policy cap of 60: the cap is what the person set.
    let set_display = oyna_protocol::SetDisplay {
        display: oyna_protocol::DisplayCapability::variable(240, 48),
    };
    client
        .write_all(&set_display.packet())
        .await
        .expect("set display");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    assert_eq!(
        state.last_fps(0),
        Some(60),
        "the encoder is not retargeted when the cap did not change"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_matched_display_is_what_the_session_captures() {
    let state = PipelineState::with_displays(4);
    let selector = Arc::new(FakeSelector {
        monitor: 2,
        ..FakeSelector::default()
    });
    let (mut client, server, state) = spawn_display_session_with(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
        Some(Arc::clone(&selector) as Arc<dyn DisplaySelector>),
        None,
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    read_kind(&mut client, TYPE_CAPABILITIES).await;

    assert_eq!(
        selector.asked(),
        [ViewerScreen {
            width: 1280,
            height: 720,
            refresh_millihz: 60_000,
        }],
        "the selector is asked for the screen the hello names"
    );
    assert_eq!(
        state.opened_displays(),
        vec![2],
        "the session captures the display the selector made, not the configured one"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_selector_that_cannot_match_falls_back_to_the_configured_display() {
    let state = PipelineState::with_displays(4);
    let selector = Arc::new(FakeSelector {
        monitor: 2,
        fail: true,
        ..FakeSelector::default()
    });
    let (mut client, server, state) = spawn_display_session_with(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
        Some(Arc::clone(&selector) as Arc<dyn DisplaySelector>),
        None,
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(
        read_kind(&mut client, TYPE_ACK).await[0],
        0,
        "a host that cannot match must still serve"
    );
    read_kind(&mut client, TYPE_CAPABILITIES).await;

    assert_eq!(selector.asked().len(), 1, "the selector was tried");
    assert_eq!(
        state.opened_displays(),
        vec![0],
        "the session falls back to the monitor it was configured with"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_hello_that_names_no_screen_is_not_matched() {
    let state = PipelineState::with_displays(4);
    let selector = Arc::new(FakeSelector {
        monitor: 2,
        ..FakeSelector::default()
    });
    let (mut client, server, state) = spawn_display_session_with(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
        Some(Arc::clone(&selector) as Arc<dyn DisplaySelector>),
        None,
    );
    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: 0,
        width: 1280,
        height: 720,
        fps: 0,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client
        .write_all(&packet(TYPE_HELLO, 0, &hello.encode_payload()))
        .await
        .expect("hello");

    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    read_kind(&mut client, TYPE_CAPABILITIES).await;
    assert!(
        selector.asked().is_empty(),
        "a viewer that did not say what rate it is watching at is not matched"
    );
    assert_eq!(
        state.opened_displays(),
        vec![0],
        "the session still serves, on the configured display"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_watch_only_viewer_is_never_offered_or_given_another_display() {
    let state = PipelineState::with_displays(4);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(true, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    let capabilities = read_kind(&mut client, TYPE_CAPABILITIES).await;
    let json: serde_json::Value = serde_json::from_slice(&capabilities).expect("JSON");
    assert!(
        json.get("multiDisplay").is_none(),
        "a watch-only viewer cannot open a stream, so the capability is absent"
    );

    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp");
    let port = socket.local_addr().expect("addr").port();
    client
        .write_all(&stream_open(1, 1, port))
        .await
        .expect("open");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.status, oyna_protocol::StreamStatus::BadRequest as u8);
    assert_eq!(state.opened_displays(), vec![0], "only stream 0 captured");

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn a_display_that_disappears_closes_its_stream_as_gone() {
    let state = PipelineState::with_displays(4);
    let (mut client, server, state) = spawn_display_session(
        &state,
        ViewerAccess::new(false, Instant::now()),
        stream_config(),
    );
    client.write_all(&stream_hello()).await.expect("hello");
    assert_eq!(read_kind(&mut client, TYPE_ACK).await[0], 0);
    read_kind(&mut client, TYPE_CAPABILITIES).await;

    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("udp");
    let port = socket.local_addr().expect("addr").port();
    client
        .write_all(&stream_open(1, 1, port))
        .await
        .expect("open 1");
    let ack = oyna_protocol::StreamAck::decode(&read_kind(&mut client, 32).await).expect("ack");
    assert_eq!(ack.status, 0);

    // The display is unplugged; the session notices on its next check.
    state.alive.store(1, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_millis(2_100)).await;
    client.write_all(&ping_packet(1)).await.expect("ping");
    let payload = read_kind(&mut client, 33).await;
    let close = oyna_protocol::StreamClose::decode(&payload).expect("streamClose");
    assert_eq!(close.stream_id, 1);
    assert_eq!(
        close.reason,
        oyna_protocol::StreamCloseReason::Gone as u8,
        "an unplugged display is `gone`, not a viewer close"
    );
    assert_eq!(state.stopped.load(Ordering::Relaxed), 1);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[test]
fn a_single_display_is_not_advertised_as_multi_display() {
    // The backend can do it, but there is nothing to open: no capability.
    let single = PipelineState::with_displays(1);
    let display = PipelineDisplay(Arc::clone(&single));
    assert!(
        crate::session::multi_display_offer(
            &display,
            true,
            ViewerAccess::new(false, Instant::now())
        )
        .is_none()
    );
    let several = PipelineState::with_displays(2);
    assert!(
        crate::session::multi_display_offer(
            &PipelineDisplay(several),
            true,
            ViewerAccess::new(false, Instant::now())
        )
        .is_some()
    );
    // A backend that cannot serve extra pipelines never advertises.
    assert!(
        crate::session::multi_display_offer(
            &FakeDisplay(Arc::new(FakeState::default())),
            true,
            ViewerAccess::new(false, Instant::now())
        )
        .is_none()
    );
    // A plain session has no per-stream keys, so it is not offered either.
    assert!(
        crate::session::multi_display_offer(
            &PipelineDisplay(PipelineState::with_displays(2)),
            false,
            ViewerAccess::new(false, Instant::now())
        )
        .is_none()
    );
}

#[test]
fn the_stream_manager_supports_minimise_and_hands_out_ids() {
    let state = PipelineState::with_displays(2);
    let display = PipelineDisplay(Arc::clone(&state));
    let config = stream_config();
    let (write_tx, mut write_rx) = mpsc::channel(8);
    // Drain the session's writer so the fake backends never block.
    let drain = std::thread::spawn(move || while write_rx.blocking_recv().is_some() {});
    let context = crate::streams::StreamContext {
        config: &config,
        display: &display,
        write_tx: &write_tx,
        peer_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        secrets: &TEST_STREAM_SECRETS,
        epoch_us: Arc::new(AtomicU64::new(1)),
    };
    let mut streams = crate::streams::SessionStreams::new(0, 60, 8_000_000, 60);
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("udp");
    let port = socket.local_addr().expect("addr").port();
    let outcome = streams.open(
        oyna_protocol::StreamOpen {
            stream_id: 1,
            display_id: 1,
            width: 1280,
            height: 720,
            fps: 60,
            bitrate_kbps: 8_000,
            codec_mask: 1,
            udp_port: port,
        },
        &context,
    );
    assert_eq!(outcome.ack.status, 0);
    assert!(streams.session_id(1).is_some());
    let before = streams.granted(1).expect("granted");
    assert!(before.bitrate_bps > 0);
    // Minimising stream 0 gives its floor to the extra stream.
    let share0 = streams.set_stream0_minimised(true).expect("stream 0 share");
    assert!(share0.bitrate_bps < 4_000_000);
    let after = streams.granted(1).expect("granted");
    assert!(after.bitrate_bps > before.bitrate_bps);
    streams.stop_all();
    drop(write_tx);
    let _ = drain.join();
}

// --- Wake-on-LAN capability (plan 17, WK2) ---------------------------------

#[test]
fn the_wake_capability_is_the_pinned_json_and_only_with_interfaces() {
    let wake = vec![oyna_protocol::WakeInterface {
        mac: [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56],
        broadcast: [192, 168, 1, 255],
    }];
    let with = Capabilities::new(1920, 1080, true, true, "Mac").with_wake(Some(wake.clone()));
    let text = String::from_utf8(with.payload()).expect("UTF-8");
    assert_eq!(
        text,
        r#"{"audio":true,"audioCodecs":["pcm","opus"],"clipboard":true,"displays":[{"height":1080,"id":0,"name":"Mac","width":1920}],"frameRateControl":true,"heartbeat":true,"version":1,"wake":{"interfaces":[{"broadcast":"192.168.1.255","mac":"3c:22:fb:12:34:56"}],"version":1}}"#
    );
    // Without interfaces the object is absent and the document is the golden.
    let without = Capabilities::new(1920, 1080, true, true, "Mac").with_wake(Some(Vec::new()));
    assert_eq!(without, Capabilities::new(1920, 1080, true, true, "Mac"));
    let json: serde_json::Value = serde_json::from_slice(&without.payload()).expect("JSON");
    assert!(json.get("wake").is_none());
}

#[test]
fn wake_interfaces_require_a_trusted_device_session() {
    let source = FakeWake;
    assert!(crate::session::wake_interfaces(false, Some(&source)).is_none());
    assert!(
        crate::session::wake_interfaces(true, None).is_none(),
        "a platform without interfaces advertises none"
    );
    let interfaces = crate::session::wake_interfaces(true, Some(&source)).expect("trusted");
    assert_eq!(interfaces.len(), 2);
    assert_eq!(interfaces[0].mac, [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56]);
}

#[tokio::test]
async fn an_untrusted_session_never_learns_the_wake_interfaces() {
    let state = Arc::new(FakeState::default());
    let mut backends = test_backends(&state, FakePrompter::control());
    // The platform can enumerate interfaces; the session still must not send
    // them to a plain viewer (`trust` is `None`, which is every path except
    // mutual device TLS).
    backends.wake = Some(Arc::new(FakeWake));
    let backends = Arc::new(backends);
    let config = Arc::new(test_config());
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);
    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, TYPE_CAPABILITIES);
    let json: serde_json::Value = serde_json::from_slice(&payload).expect("JSON");
    assert!(
        json.get("wake").is_none(),
        "a plain viewer must not see the MAC: {json}"
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

// --- Power assertions (plan 17, WK1) ---------------------------------------

/// Starts one session with the backends supplied, returning both ends.
fn spawn_session(
    backends: Backends,
    access: ViewerAccess,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), String>>,
) {
    let config = Arc::new(test_config());
    let backends = Arc::new(backends);
    let (client, host_side) = tokio::io::duplex(64 * 1_024);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            access,
            MediaKeys::default(),
            None,
        )
        .await
    });
    (client, server)
}

#[tokio::test]
async fn a_session_takes_the_power_assertions_and_releases_them_at_the_end() {
    let state = Arc::new(FakeState::default());
    let counter = CountingPower::new();
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.power = Some(SessionPower::new(counter.clone()));
    let (mut client, server) = spawn_session(backends, ViewerAccess::new(false, Instant::now()));

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    assert_eq!(next_packet(&mut client).await.0, TYPE_CAPABILITIES);
    assert_eq!(counter.takes(PowerScope::System), 1);
    assert_eq!(counter.takes(PowerScope::Display), 1);
    assert_eq!(counter.releases(PowerScope::System), 0);

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("session ends");
    assert_eq!(counter.releases(PowerScope::System), 1);
    assert_eq!(counter.releases(PowerScope::Display), 1);
}

#[tokio::test]
async fn two_concurrent_sessions_share_one_assertion_pair() {
    let counter = CountingPower::new();
    let power = SessionPower::new(counter.clone());
    let mut first = test_backends(&Arc::new(FakeState::default()), FakePrompter::control());
    first.power = Some(Arc::clone(&power));
    let mut second = test_backends(&Arc::new(FakeState::default()), FakePrompter::control());
    // The engine builds one `SessionPower` per host, so both sessions share it.
    second.power = Some(power);

    let (mut client_one, server_one) =
        spawn_session(first, ViewerAccess::new(false, Instant::now()));
    let (mut client_two, server_two) =
        spawn_session(second, ViewerAccess::new(false, Instant::now()));
    for client in [&mut client_one, &mut client_two] {
        client.write_all(&hello_packet()).await.expect("hello");
        assert_eq!(next_packet(client).await.0, TYPE_ACK);
        assert_eq!(next_packet(client).await.0, TYPE_CAPABILITIES);
    }
    assert_eq!(counter.takes(PowerScope::System), 1, "one assertion pair");

    drop(client_one);
    let _ = tokio::time::timeout(Duration::from_secs(5), server_one).await;
    assert_eq!(
        counter.releases(PowerScope::System),
        0,
        "one session remains"
    );
    drop(client_two);
    let _ = tokio::time::timeout(Duration::from_secs(5), server_two).await;
    assert_eq!(counter.releases(PowerScope::System), 1);
}

#[tokio::test]
async fn an_error_after_the_hello_still_releases_the_power_assertions() {
    let state = Arc::new(FakeState::default());
    let counter = CountingPower::new();
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.power = Some(SessionPower::new(counter.clone()));
    let (mut client, server) = spawn_session(backends, ViewerAccess::new(false, Instant::now()));

    // The fake display only encodes H.264, so a HEVC-only hello is refused
    // after the session began: the guard must still release.
    let hello = Hello {
        version: 1,
        codec: Codec::Hevc.wire_id(),
        flags: 0,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client
        .write_all(&packet(TYPE_HELLO, 0, &hello.encode_payload()))
        .await
        .expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    let result = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("session ends")
        .expect("no panic");
    assert!(result.is_err(), "no common codec is an error");
    assert_eq!(counter.takes(PowerScope::System), 1);
    assert_eq!(counter.releases(PowerScope::System), 1);
    assert_eq!(counter.releases(PowerScope::Display), 1);
}

/// Plan 10 M2: the sequenced path (OYN2 datagrams or their OYN1 type 28
/// mirror) applies events strictly in order, once, and holds later events
/// behind a gap until it fills.
#[tokio::test]
async fn session_applies_sequenced_input_once_and_in_order() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    assert_eq!(next_packet(&mut client).await.0, TYPE_CAPABILITIES);

    let batch = |events: &[(u32, InputEvent)]| {
        InputBatch {
            events: events.to_vec(),
        }
        .encode()
        .expect("encode")
    };
    let sequenced = |payload: Vec<u8>| packet(TYPE_INPUT_SEQ, 0, &payload);

    // In order: pointer then key.
    client
        .write_all(&sequenced(batch(&[
            (
                0,
                InputEvent::Pointer {
                    stream_id: 0,
                    x: 10,
                    y: 20,
                    buttons: 1,
                },
            ),
            (
                1,
                InputEvent::Key {
                    keysym: 0x61,
                    hid_usage: 4,
                    down: true,
                },
            ),
        ])))
        .await
        .expect("batch");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(
        state.pointers.lock().expect("pointers").as_slice(),
        &[(1, 10, 20)]
    );
    assert_eq!(state.keys.lock().expect("keys").as_slice(), &[(true, 0x61)]);

    // The same batch again (the mirrored copy) applies nothing twice.
    client
        .write_all(&sequenced(batch(&[
            (
                0,
                InputEvent::Pointer {
                    stream_id: 0,
                    x: 10,
                    y: 20,
                    buttons: 1,
                },
            ),
            (
                1,
                InputEvent::Key {
                    keysym: 0x61,
                    hid_usage: 4,
                    down: true,
                },
            ),
        ])))
        .await
        .expect("duplicate");
    client.write_all(&ping_packet(2)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(state.pointers.lock().expect("pointers").len(), 1);
    assert_eq!(state.keys.lock().expect("keys").len(), 1);

    // 3 arrives before 2: it waits, then both apply in sequence order.
    client
        .write_all(&sequenced(batch(&[(
            3,
            InputEvent::Pointer {
                stream_id: 0,
                x: 50,
                y: 60,
                buttons: 0,
            },
        )])))
        .await
        .expect("ahead");
    client.write_all(&ping_packet(3)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(state.pointers.lock().expect("pointers").len(), 1);

    client
        .write_all(&sequenced(batch(&[(
            2,
            InputEvent::Pointer {
                stream_id: 0,
                x: 30,
                y: 40,
                buttons: 0,
            },
        )])))
        .await
        .expect("gap fill");
    client.write_all(&ping_packet(4)).await.expect("ping");
    sync(&mut client).await;
    assert_eq!(
        state.pointers.lock().expect("pointers").as_slice(),
        &[(1, 10, 20), (0, 30, 40), (0, 50, 60)]
    );

    drop(client);
    let _ = tokio::time::timeout(Duration::from_secs(5), server).await;
}

#[tokio::test]
async fn session_handles_touch_pen_and_pause_events() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let backends = Arc::new(test_backends(&state, FakePrompter::control()));
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: 0,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 20_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client.write_all(&hello.packet()).await.expect("hello");
    let (ack_type, _) = read_packet(&mut client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);
    let (cap_type, _) = read_packet(&mut client).await.expect("capabilities");
    assert_eq!(
        cap_type,
        oyna_protocol::header::PacketType::Capabilities.wire_id()
    );

    // Send touch event (packet 34)
    let touch = oyna_protocol::TouchEvent {
        touch_id: 1,
        x: 450,
        y: 600,
        action: 0, // Down
        pressure: 1000,
        major_axis: 10,
        minor_axis: 10,
    };
    client
        .write_all(&oyna_protocol::touch_packet(&touch))
        .await
        .expect("touch");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    // Send pen event (packet 35)
    let pen = oyna_protocol::PenEvent {
        x: 300,
        y: 400,
        pressure: 2048,
        tilt_x: 15,
        tilt_y: -10,
        buttons: 1,
        action: 1, // Move
    };
    client
        .write_all(&oyna_protocol::pen_packet(&pen))
        .await
        .expect("pen");
    client.write_all(&ping_packet(2)).await.expect("ping");
    sync(&mut client).await;

    // Send pause command (control 24)
    client
        .write_all(&control(oyna_protocol::CONTROL_PAUSE, 1))
        .await
        .expect("pause");
    client.write_all(&ping_packet(3)).await.expect("ping");
    sync(&mut client).await;

    assert_eq!(
        state.pointers.lock().expect("pointers").as_slice(),
        &[(1, 450, 600), (1, 300, 400)]
    );

    drop(client);
    let _ = server.await;
}

#[tokio::test]
async fn session_issues_and_accepts_fast_resume_token() {
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(8_192);

    let coordinator = Arc::new(crate::takeover::SessionCoordinator::new());
    let resume_tokens = Arc::new(crate::resume::ResumeTokenStore::new());

    let server_tokens = Arc::clone(&resume_tokens);
    let server = tokio::spawn(async move {
        let info = crate::takeover::ActiveSessionInfo {
            peer_name: "test_viewer".to_string(),
            peer_key: [7u8; 32],
            is_owner: true,
        };
        crate::session::serve_client_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
            Some(&coordinator),
            Some(&server_tokens),
            Some(info),
            None,
        )
        .await
    });

    let hello = hello_packet();
    client.write_all(&hello).await.expect("hello");
    let (ack_type, _) = read_packet(&mut client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);

    let (token_type, token_payload) = read_packet(&mut client).await.expect("token");
    assert_eq!(token_type, oyna_protocol::TYPE_RESUME_TOKEN);
    let token = oyna_protocol::decode_resume_token(&token_payload).expect("decode token");
    assert_ne!(token, [0u8; 32]);

    drop(client);
    let _ = server.await;

    // Resumption on a new connection with that token
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut resume_client, host_side) = tokio::io::duplex(8_192);
    let server_tokens = Arc::clone(&resume_tokens);
    let server = tokio::spawn(async move {
        let info = crate::takeover::ActiveSessionInfo {
            peer_name: "test_viewer".to_string(),
            peer_key: [7u8; 32],
            is_owner: true,
        };
        crate::session::serve_client_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
            None,
            Some(&server_tokens),
            Some(info),
            None,
        )
        .await
    });

    let resume_pkt = oyna_protocol::resume_packet(&token, 0, None, None);
    resume_client.write_all(&resume_pkt).await.expect("resume");

    let (ack_type, _) = read_packet(&mut resume_client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);

    // Host should also issue a new resume token for the resumed connection
    let (new_token_type, new_token_payload) =
        read_packet(&mut resume_client).await.expect("new token");
    assert_eq!(new_token_type, oyna_protocol::TYPE_RESUME_TOKEN);
    let new_token =
        oyna_protocol::decode_resume_token(&new_token_payload).expect("decode new token");
    assert_ne!(new_token, token, "fresh single-use token issued");

    drop(resume_client);
    let _ = server.await;
}

#[tokio::test]
#[allow(clippy::similar_names)]
async fn session_takeover_in_use_ack_and_takeover_notice() {
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let active_viewers = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let coordinator = Arc::new(crate::takeover::SessionCoordinator::new());
    let resume_tokens = Arc::new(crate::resume::ResumeTokenStore::new());

    // 1. First viewer connects (STUDIO-PC)
    let (mut client1, host_side1) = tokio::io::duplex(8_192);
    let slot1 = crate::admission::ViewerSlot::acquire(&active_viewers, 1).expect("slot");

    let c_coord = Arc::clone(&coordinator);
    let c_tokens = Arc::clone(&resume_tokens);
    let c_active = Arc::clone(&active_viewers);
    let c_config = config.clone();
    let c_state = Arc::clone(&state);
    let server1 = tokio::spawn(async move {
        let _slot = slot1;
        let c_backends = test_backends(&c_state, FakePrompter::control());
        let info = crate::takeover::ActiveSessionInfo {
            peer_name: "STUDIO-PC".to_string(),
            peer_key: [1u8; 32],
            is_owner: true,
        };
        crate::admission::admit_and_serve_with_continuity(
            host_side1,
            peer(),
            &c_config,
            &c_backends,
            true,
            MediaKeys::default(),
            false,
            false,
            None,
            None,
            true,
            Some(&c_coord),
            Some(&c_tokens),
            Some(info),
            Some(&c_active),
            None,
        )
        .await
    });

    client1.write_all(&hello_packet()).await.expect("hello");
    let (ack_type, _) = read_packet(&mut client1).await.expect("ack1");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);
    let (token_type, _) = read_packet(&mut client1).await.expect("token1");
    assert_eq!(token_type, oyna_protocol::TYPE_RESUME_TOKEN);
    let (cap_type, _) = read_packet(&mut client1).await.expect("cap1");
    assert_eq!(
        cap_type,
        oyna_protocol::header::PacketType::Capabilities.wire_id()
    );

    // 2. Second viewer (iPad) connects without takeover flag: gets in_use with "STUDIO-PC"
    let (mut client2, host_side2) = tokio::io::duplex(8_192);
    let slot2_attempt = crate::admission::ViewerSlot::acquire(&active_viewers, 1);
    assert!(
        slot2_attempt.is_none(),
        "no slot available while STUDIO-PC is streaming"
    );

    let c_coord = Arc::clone(&coordinator);
    let c_tokens = Arc::clone(&resume_tokens);
    let c_active = Arc::clone(&active_viewers);
    let c_config = config.clone();
    let c_state = Arc::clone(&state);
    let server2 = tokio::spawn(async move {
        let c_backends = test_backends(&c_state, FakePrompter::control());
        let info = crate::takeover::ActiveSessionInfo {
            peer_name: "iPad".to_string(),
            peer_key: [2u8; 32],
            is_owner: true,
        };
        crate::admission::admit_and_serve_with_continuity(
            host_side2,
            peer(),
            &c_config,
            &c_backends,
            false,
            MediaKeys::default(),
            false,
            false,
            None,
            None,
            true,
            Some(&c_coord),
            Some(&c_tokens),
            Some(info),
            Some(&c_active),
            None,
        )
        .await
    });

    client2.write_all(&hello_packet()).await.expect("hello2");
    let (ack2_type, ack2_payload) = read_packet(&mut client2).await.expect("ack2");
    assert_eq!(ack2_type, oyna_protocol::TYPE_ACK);
    let ack2 = oyna_protocol::HelloAck::decode(&ack2_payload).expect("decode ack2");
    assert_eq!(ack2.status, oyna_protocol::ACK_STATUS_IN_USE);
    assert_eq!(ack2.holder_name.as_deref(), Some("STUDIO-PC"));
    let _ = server2.await;

    // 3. Second viewer reconnects WITH takeover flag: takes over from STUDIO-PC
    let (mut client3, host_side3) = tokio::io::duplex(8_192);
    let c_coord = Arc::clone(&coordinator);
    let c_tokens = Arc::clone(&resume_tokens);
    let c_active = Arc::clone(&active_viewers);
    let c_config = config.clone();
    let c_state = Arc::clone(&state);
    let server3 = tokio::spawn(async move {
        let c_backends = test_backends(&c_state, FakePrompter::control());
        let info = crate::takeover::ActiveSessionInfo {
            peer_name: "iPad".to_string(),
            peer_key: [2u8; 32],
            is_owner: true,
        };
        crate::admission::admit_and_serve_with_continuity(
            host_side3,
            peer(),
            &c_config,
            &c_backends,
            false,
            MediaKeys::default(),
            false,
            false,
            None,
            None,
            true,
            Some(&c_coord),
            Some(&c_tokens),
            Some(info),
            Some(&c_active),
            None,
        )
        .await
    });

    let mut takeover_hello =
        oyna_protocol::Hello::parse(&hello_packet()[oyna_protocol::HEADER_SIZE..]).expect("parse");
    takeover_hello.flags |= oyna_protocol::HELLO_FLAG_TAKEOVER;
    client3
        .write_all(&takeover_hello.packet())
        .await
        .expect("takeover hello");

    // Client 1 should receive TYPE_NOTICE "Taken over by iPad" and close!
    let (notice_type, notice_payload) = read_packet(&mut client1).await.expect("notice");
    assert_eq!(notice_type, oyna_protocol::TYPE_NOTICE);
    assert_eq!(
        std::str::from_utf8(&notice_payload).unwrap(),
        "Taken over by iPad"
    );

    let server1_res = server1.await.unwrap();
    assert!(
        server1_res.is_ok(),
        "server 1 gracefully closed on takeover"
    );

    // Client 3 receives ACK and starts streaming!
    let (ack3_type, ack3_payload) = read_packet(&mut client3).await.expect("ack3");
    assert_eq!(ack3_type, oyna_protocol::TYPE_ACK);
    let ack3 = oyna_protocol::HelloAck::decode(&ack3_payload).expect("decode ack3");
    assert_eq!(ack3.status, 0, "takeover session admitted");

    drop(client3);
    let _ = server3.await;
}

#[derive(Debug, Default)]
struct TrackingMuteState {
    muted: bool,
    mute_count: usize,
    restore_count: usize,
}

#[derive(Debug, Clone, Default)]
struct TrackingAudioMute(Arc<Mutex<TrackingMuteState>>);

#[derive(Debug)]
struct TrackingMuteGuard(Arc<Mutex<TrackingMuteState>>, bool);

impl MuteGuard for TrackingMuteGuard {
    fn restore(&mut self) {
        if !self.1 {
            self.1 = true;
            let mut state = self.0.lock().expect("lock");
            state.muted = false;
            state.restore_count += 1;
        }
    }
}

impl Drop for TrackingMuteGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

impl AudioMuteControl for TrackingAudioMute {
    fn mute(&self) -> Result<Box<dyn MuteGuard>, String> {
        let mut state = self.0.lock().expect("lock");
        state.muted = true;
        state.mute_count += 1;
        Ok(Box::new(TrackingMuteGuard(Arc::clone(&self.0), false)))
    }
}

#[tokio::test]
async fn session_mutes_laptop_speakers_while_casting_and_restores_on_pill_toggle() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let mute_state = Arc::new(Mutex::new(TrackingMuteState::default()));
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.audio_mute = Some(Arc::new(TrackingAudioMute(Arc::clone(&mute_state))));
    let backends = Arc::new(backends);
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    let _ = next_packet(&mut client).await;
    let _ = next_packet(&mut client).await;

    // Initially audio is off; speakers are NOT muted.
    assert!(!mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").mute_count, 0);

    // 1. Viewer enables audio (control 21, value 1 = PCM)
    client
        .write_all(&control(oyna_protocol::CONTROL_AUDIO, 1))
        .await
        .expect("audio on");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    // Speakers should now be muted!
    assert!(mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").mute_count, 1);
    assert_eq!(mute_state.lock().expect("lock").restore_count, 0);

    // 2. Pill toggle: "Also play on the Mac/host" (control 26, value 0 = unmute host speakers)
    client
        .write_all(&control(oyna_protocol::CONTROL_SPEAKER_MUTE, 0))
        .await
        .expect("speaker unmute");
    client.write_all(&ping_packet(2)).await.expect("ping");
    sync(&mut client).await;

    // Speakers should be unmuted (restored) while casting continues!
    assert!(!mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").restore_count, 1);

    // 3. Pill toggle flipped back: mute host speakers again (control 26, value 1)
    client
        .write_all(&control(oyna_protocol::CONTROL_SPEAKER_MUTE, 1))
        .await
        .expect("speaker mute");
    client.write_all(&ping_packet(3)).await.expect("ping");
    sync(&mut client).await;

    assert!(mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").mute_count, 2);

    // 4. Viewer turns audio off (control 21, value 0 = off)
    client
        .write_all(&control(oyna_protocol::CONTROL_AUDIO, 0))
        .await
        .expect("audio off");
    client.write_all(&ping_packet(4)).await.expect("ping");
    sync(&mut client).await;

    // Speakers should be unmuted when audio turns off!
    assert!(!mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").restore_count, 2);

    // 5. Viewer turns audio back on (control 21, value 1)
    client
        .write_all(&control(oyna_protocol::CONTROL_AUDIO, 1))
        .await
        .expect("audio on");
    client.write_all(&ping_packet(5)).await.expect("ping");
    sync(&mut client).await;

    assert!(mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").mute_count, 3);

    // 6. Viewer disconnects - session ends. Speakers must be restored cleanly!
    drop(client);
    let _ = server.await;

    assert!(!mute_state.lock().expect("lock").muted);
    assert_eq!(mute_state.lock().expect("lock").restore_count, 3);
}

#[tokio::test]
async fn session_both_audio_mode_never_mutes_host_when_speaker_mute_zero_precedes_audio_on() {
    let state = Arc::new(FakeState::default());
    let config = Arc::new(test_config());
    let mute_state = Arc::new(Mutex::new(TrackingMuteState::default()));
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.audio_mute = Some(Arc::new(TrackingAudioMute(Arc::clone(&mute_state))));
    let backends = Arc::new(backends);
    let (mut client, host_side) = tokio::io::duplex(64 * 1_024);

    let server = tokio::spawn({
        let config = Arc::clone(&config);
        let backends = Arc::clone(&backends);
        async move {
            crate::session::serve_client(
                host_side,
                peer(),
                &config,
                &backends,
                ViewerAccess::new(false, Instant::now()),
                MediaKeys::default(),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.expect("hello");
    let _ = next_packet(&mut client).await;
    let _ = next_packet(&mut client).await;

    // Client sends CONTROL_SPEAKER_MUTE(0) before CONTROL_AUDIO(1) for "Both" output mode.
    client
        .write_all(&control(oyna_protocol::CONTROL_SPEAKER_MUTE, 0))
        .await
        .expect("speaker unmute");
    client
        .write_all(&control(oyna_protocol::CONTROL_AUDIO, 1))
        .await
        .expect("audio on");
    client.write_all(&ping_packet(1)).await.expect("ping");
    sync(&mut client).await;

    {
        let guard = mute_state.lock().expect("lock");
        assert!(!guard.muted);
        assert_eq!(guard.mute_count, 0);
    }

    drop(client);
    let _ = server.await;
}

#[tokio::test]
async fn preconnect_udp_activation_does_not_wait_for_audio_capabilities() {
    let state = Arc::new(FakeState {
        immediate_frame: Some(tokio::sync::Notify::new()),
        ..FakeState::default()
    });
    let (release, wait) = std::sync::mpsc::channel();
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.audio = Some(Arc::new(WaitingAudio(Mutex::new(wait))));
    let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (mut client, host_side) = tokio::io::duplex(8192);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            local_peer(),
            &test_config(),
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });
    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: oyna_protocol::HELLO_FLAG_PRECONNECT,
        width: 1280,
        height: 720,
        fps: 60,
        bitrate_kbps: 8_000,
        quality: 0,
        codec_mask: None,
        udp_port: Some(socket.local_addr().unwrap().port()),
        udp_session: Some(17),
    };
    client.write_all(&hello.packet()).await.unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    tokio::time::timeout(
        Duration::from_secs(3),
        state.immediate_frame.as_ref().unwrap().notified(),
    )
    .await
    .expect("IDR cached while audio is blocked");
    client
        .write_all(&control(oyna_protocol::CONTROL_ACTIVATE, 0))
        .await
        .unwrap();
    let mut receiver = oyna_transport::Receiver::new(17);
    let mut buffer = [0; 2048];
    let frame = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let n = socket.recv(&mut buffer).await.unwrap();
            if let Some(frame) = receiver
                .ingest_datagram(&buffer[..n], Instant::now())
                .unwrap()
            {
                break frame;
            }
        }
    })
    .await
    .expect("first UDP video before audio starts");
    assert!(frame.keyframe);
    assert_eq!(frame.data, b"first");
    release.send(()).unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_CAPABILITIES);
    drop(client);
    let _ = server.await.unwrap();
}

#[tokio::test]
async fn preconnect_activation_releases_picture_while_capture_is_still_opening() {
    let (finish_open, wait) = std::sync::mpsc::channel();
    let state = Arc::new(FakeState {
        finish_open: Some(Mutex::new(wait)),
        immediate_frame: Some(tokio::sync::Notify::new()),
        ..FakeState::default()
    });
    let mut backends = test_backends(&state, FakePrompter::control());
    let observer = Arc::new(RecordingObserver::default());
    backends.observer = observer.clone();
    let (mut client, host_side) = tokio::io::duplex(8_192);
    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &test_config(),
            &backends,
            ViewerAccess::new(true, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });
    client
        .write_all(&hello_with_flags(oyna_protocol::HELLO_FLAG_PRECONNECT))
        .await
        .unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_ACK);
    tokio::time::timeout(
        Duration::from_secs(3),
        state.immediate_frame.as_ref().unwrap().notified(),
    )
    .await
    .expect("encoded inside open");
    assert_eq!(observer.activations.load(Ordering::SeqCst), 0);
    client
        .write_all(&control(oyna_protocol::CONTROL_ACTIVATE, 0))
        .await
        .unwrap();
    assert_eq!(next_packet(&mut client).await.0, TYPE_CAPABILITIES);
    let (kind, payload) = next_packet(&mut client).await;
    assert_eq!(kind, oyna_protocol::TYPE_VIDEO);
    assert!(payload.ends_with(b"first"));
    finish_open.send(()).expect("capture still opening");
    assert_eq!(observer.activations.load(Ordering::SeqCst), 1);
    drop(client);
    let _ = server.await.unwrap();
}

#[tokio::test]
async fn session_preconnect_warms_encoder_and_activates_on_command() {
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let mut backends = test_backends(&state, FakePrompter::control());
    let observer = Arc::new(RecordingObserver::default());
    backends.observer = observer.clone();
    let (mut client, host_side) = tokio::io::duplex(8_192);

    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });

    client
        .write_all(&hello_with_flags(oyna_protocol::HELLO_FLAG_PRECONNECT))
        .await
        .expect("hello");

    let (ack_type, _) = read_packet(&mut client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);

    // Capabilities packet follows ack
    let (caps_type, _) = read_packet(&mut client).await.expect("capabilities");
    assert_eq!(caps_type, oyna_protocol::TYPE_CAPABILITIES);

    // Initial capture frame is generated by fake display to warm the encoder
    state
        .sink
        .0
        .lock()
        .expect("sink")
        .as_ref()
        .expect("sink exists")
        .on_encoded(EncodedFrame {
            data: &[0, 0, 0, 1, 0x65, 1, 2, 3],
            keyframe: true,
            pts_us: 10_000,
            capture_host_us: 10_000,
            send_host_us: 10_000,
        });

    // While pre-connected (paused), client should NOT receive any video packet yet
    let peek_timeout =
        tokio::time::timeout(Duration::from_millis(100), read_packet(&mut client)).await;
    assert!(
        peek_timeout.is_err(),
        "no video packets sent while pre-connected"
    );

    // Viewer activates session (Phase 2 D8 pre-connect promote)
    assert_eq!(observer.activations.load(Ordering::SeqCst), 0);
    client
        .write_all(&control(oyna_protocol::CONTROL_ACTIVATE, 0))
        .await
        .expect("activate");

    // Flushed warm keyframe is immediately received!
    let (video_type, video_payload) = read_packet(&mut client).await.expect("video");
    assert_eq!(video_type, oyna_protocol::TYPE_VIDEO);
    assert!(!video_payload.is_empty(), "flushed warm keyframe received");

    assert_eq!(observer.activations.load(Ordering::SeqCst), 1);
    drop(client);
    let _ = server.await;
}

/// Opens a pre-connected session with `access`, warms the fake encoder with
/// one keyframe, asks for a thumbnail, and returns the first packet the
/// viewer reads within 300 ms, if any.
async fn preconnect_thumbnail_reply(access: ViewerAccess) -> Option<(u8, Vec<u8>)> {
    preconnect_thumbnail_replies(access, 1)
        .await
        .pop()
        .flatten()
}

/// Like [`preconnect_thumbnail_reply`], asking `requests` times in a row with
/// the same warm keyframe cached; one reply (or none) per request.
async fn preconnect_thumbnail_replies(
    access: ViewerAccess,
    requests: usize,
) -> Vec<Option<(u8, Vec<u8>)>> {
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(8_192);

    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            access,
            MediaKeys::default(),
            None,
        )
        .await
    });

    let hello = Hello {
        version: 1,
        codec: Codec::H264.wire_id(),
        flags: oyna_protocol::HELLO_FLAG_PRECONNECT,
        width: 480,
        height: 270,
        fps: 60,
        bitrate_kbps: 2_000,
        quality: 0,
        codec_mask: None,
        udp_port: None,
        udp_session: None,
    };
    client
        .write_all(&packet(TYPE_HELLO, 0, &hello.encode_payload()))
        .await
        .expect("hello");
    let (ack_type, _) = read_packet(&mut client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);
    let (caps_type, _) = read_packet(&mut client).await.expect("capabilities");
    assert_eq!(caps_type, oyna_protocol::TYPE_CAPABILITIES);

    state
        .sink
        .0
        .lock()
        .expect("sink")
        .as_ref()
        .expect("sink exists")
        .on_encoded(EncodedFrame {
            data: &[0, 0, 0, 1, 0x65, 1, 2, 3],
            keyframe: true,
            pts_us: 10_000,
            capture_host_us: 10_000,
            send_host_us: 10_000,
        });

    let mut replies = Vec::with_capacity(requests);
    for _ in 0..requests {
        client
            .write_all(&control(oyna_protocol::CONTROL_THUMBNAIL, 0))
            .await
            .expect("thumbnail");
        replies.push(
            tokio::time::timeout(Duration::from_millis(300), read_packet(&mut client))
                .await
                .ok()
                .and_then(Result::ok),
        );
    }

    // Still paused: a thumbnail is one picture, not the start of a stream.
    if replies.iter().any(Option::is_some) {
        state
            .sink
            .0
            .lock()
            .expect("sink")
            .as_ref()
            .expect("sink exists")
            .on_encoded(EncodedFrame {
                data: &[0, 0, 0, 1, 0x41, 9, 9],
                keyframe: false,
                pts_us: 20_000,
                capture_host_us: 20_000,
                send_host_us: 20_000,
            });
        let next = tokio::time::timeout(Duration::from_millis(100), read_packet(&mut client)).await;
        assert!(next.is_err(), "nothing streams after the thumbnail");
    }

    drop(client);
    let _ = server.await;
    replies
}

#[tokio::test]
async fn a_second_thumbnail_within_two_seconds_is_not_sent() {
    let replies = preconnect_thumbnail_replies(ViewerAccess::new(false, Instant::now()), 2).await;
    assert!(replies[0].is_some(), "the first request is answered");
    assert!(
        replies[1].is_none(),
        "a burst of requests cannot turn thumbnails into a stream"
    );
}

#[tokio::test]
async fn a_paired_device_gets_one_thumbnail_without_activating() {
    let reply = preconnect_thumbnail_reply(ViewerAccess::new(false, Instant::now())).await;
    let (kind, payload) = reply.expect("a thumbnail keyframe");
    assert_eq!(kind, oyna_protocol::TYPE_VIDEO);
    assert_ne!(payload.as_slice(), &[] as &[u8]);
}

#[tokio::test]
async fn a_watch_only_viewer_gets_no_thumbnail() {
    let reply = preconnect_thumbnail_reply(ViewerAccess::new(true, Instant::now())).await;
    assert!(
        reply.is_none(),
        "watch-only viewers are not sent pictures this way"
    );
}

#[tokio::test]
async fn a_one_off_visitor_gets_no_thumbnail_even_with_control() {
    let mut access = ViewerAccess::new(false, Instant::now());
    access.mark_one_off();
    assert!(
        access.control_allowed(Instant::now()),
        "no delay set: this visitor already has control"
    );
    let reply = preconnect_thumbnail_reply(access).await;
    assert!(
        reply.is_none(),
        "a picture of the screen is only for the person's own devices"
    );
}

#[tokio::test]
async fn someone_elses_saved_device_gets_no_thumbnail() {
    let mut access = ViewerAccess::new(false, Instant::now());
    // What admission does for a trusted device that is not the person's own.
    access.deny_thumbnails();
    assert!(
        access.control_allowed(Instant::now()),
        "it still has control"
    );
    let reply = preconnect_thumbnail_reply(access).await;
    assert!(
        reply.is_none(),
        "a live picture of the screen goes only to the person's own devices"
    );
}

#[tokio::test]
async fn a_controller_only_guest_gets_no_thumbnail() {
    let mut access = ViewerAccess::new(false, Instant::now());
    access.mark_controller_only();
    let reply = preconnect_thumbnail_reply(access).await;
    assert!(
        reply.is_none(),
        "a pad guest is never sent the screen this way"
    );
}

#[tokio::test]
async fn session_preconnect_times_out_if_not_activated() {
    tokio::time::pause();

    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(8_192);

    let server = tokio::spawn(async move {
        crate::session::serve_client(
            host_side,
            peer(),
            &config,
            &backends,
            ViewerAccess::new(false, Instant::now()),
            MediaKeys::default(),
            None,
        )
        .await
    });

    client
        .write_all(&hello_with_flags(oyna_protocol::HELLO_FLAG_PRECONNECT))
        .await
        .expect("hello");

    let (ack_type, _) = read_packet(&mut client).await.expect("ack");
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);

    // Fast-forward past the 3.5s pre-connect timeout
    tokio::time::advance(Duration::from_millis(3600)).await;

    // The host should have timed out and terminated the pre-connect session
    let res = server.await.expect("server join");
    assert!(res.is_ok(), "server completed pre-connect timeout cleanly");
}

/// Phase 3 plan 03 (P3): a controller-only guest may send the batches its pad
/// snapshots travel in, and nothing else inside them is applied.
#[test]
fn a_controller_only_guest_injects_its_pad_and_not_its_click() {
    use oyna_protocol::gamepad::{GamepadState, PAD_A};
    use oyna_protocol::input_udp::InputEvent;

    let state = Arc::new(FakeState::default());
    let input: crate::input_udp::SharedInput = Mutex::new((
        Box::new(FakeInputSink(Arc::clone(&state))) as Box<dyn InputSink>,
        crate::input_udp::InputPipeline::new(),
    ));
    let source = RecordingPads::default();
    let updates = Arc::clone(&source.updates);
    let pads = Arc::new(Mutex::new(crate::gamepad::PadSlots::open(&source)));
    let now = Instant::now();
    pads.lock()
        .expect("pads")
        .attach(7, 0, oyna_protocol::PadKind::Xbox, "pad", now);

    let mut access = ViewerAccess::new(false, now);
    access.mark_controller_only();
    let snapshot = GamepadState {
        buttons: PAD_A,
        ..GamepadState::neutral(0)
    };
    let events = vec![
        (
            0,
            InputEvent::Pointer {
                stream_id: 0,
                x: 10,
                y: 10,
                buttons: 1,
            },
        ),
        (1, InputEvent::Gamepad { state: snapshot }),
        (
            2,
            InputEvent::Key {
                keysym: 0x61,
                hid_usage: 0,
                down: true,
            },
        ),
        (
            3,
            InputEvent::Relative {
                stream_id: 0,
                total_dx: 40,
                total_dy: 0,
                buttons: 0,
            },
        ),
    ];
    crate::session::feed_input_batch(
        &input,
        &pads,
        &crate::input_tag::InputTag::new(),
        7,
        "127.0.0.1:0".parse().expect("peer"),
        false,
        access,
        &events,
        now,
    );

    assert!(
        state.pointers.lock().expect("pointers").is_empty(),
        "a guest's click never reaches the desktop"
    );
    assert!(
        state.keys.lock().expect("keys").is_empty(),
        "a guest's key never reaches the desktop"
    );
    assert!(
        state.relative.lock().expect("relative").is_empty(),
        "a guest cannot move the pointer"
    );
    assert_eq!(
        *updates.lock().expect("updates"),
        vec![(0, PAD_A)],
        "the pad snapshot is applied on the player slot"
    );
}

/// The same batch from a viewer with control applies everything, so the filter
/// is the guest's profile and not a change to the input path.
#[test]
fn a_viewer_with_control_still_applies_every_event_in_a_batch() {
    use oyna_protocol::gamepad::{GamepadState, PAD_B};
    use oyna_protocol::input_udp::InputEvent;

    let state = Arc::new(FakeState::default());
    let input: crate::input_udp::SharedInput = Mutex::new((
        Box::new(FakeInputSink(Arc::clone(&state))) as Box<dyn InputSink>,
        crate::input_udp::InputPipeline::new(),
    ));
    let source = RecordingPads::default();
    let updates = Arc::clone(&source.updates);
    let pads = Arc::new(Mutex::new(crate::gamepad::PadSlots::open(&source)));
    let now = Instant::now();
    pads.lock()
        .expect("pads")
        .attach(7, 0, oyna_protocol::PadKind::Xbox, "pad", now);

    let access = ViewerAccess::new(false, now);
    let snapshot = GamepadState {
        buttons: PAD_B,
        ..GamepadState::neutral(0)
    };
    let events = vec![
        (
            0,
            InputEvent::Pointer {
                stream_id: 0,
                x: 10,
                y: 10,
                buttons: 1,
            },
        ),
        (1, InputEvent::Gamepad { state: snapshot }),
        (
            2,
            InputEvent::Key {
                keysym: 0x61,
                hid_usage: 0,
                down: true,
            },
        ),
    ];
    crate::session::feed_input_batch(
        &input,
        &pads,
        &crate::input_tag::InputTag::new(),
        7,
        "127.0.0.1:0".parse().expect("peer"),
        false,
        access,
        &events,
        now,
    );

    assert_eq!(
        *state.pointers.lock().expect("pointers"),
        vec![(1, 10, 10)],
        "a viewer with control still clicks"
    );
    assert_eq!(
        *state.keys.lock().expect("keys"),
        vec![(true, 0x61)],
        "and still types"
    );
    assert_eq!(*updates.lock().expect("updates"), vec![(0, PAD_B)]);
}

#[tokio::test]
async fn saved_device_ask_each_time_prompts_before_serving_and_respects_deny_or_view_only() {
    use oyna_core::testing::MemoryKeyStore;
    use oyna_core::{DeviceId, PairedPeer, Platform};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("oyna-host-test-{tag}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let dir = TempDir::new("saved-ask");
    let runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            dir.path(),
            Arc::new(MemoryKeyStore::new()),
            "Host PC",
            Platform::Windows,
        )
        .unwrap(),
    );
    let peer_key = [7u8; 32];
    runtime
        .remember_one_off(peer_key, "Friend PC", Platform::Windows)
        .unwrap();

    // Case 1: Deny refuses the Saved peer with ask_each_time = true.
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::decline());
    let (mut client, host_side) = tokio::io::duplex(8_192);
    let trust = crate::session::TrustSync {
        runtime: Arc::clone(&runtime),
        peer_key,
        approvals: None,
        is_mine: false,
        ask_each_time: true,
    };
    let server = tokio::spawn(async move {
        crate::admission::admit_and_serve_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            true,
            MediaKeys::default(),
            false,
            false,
            None,
            Some(&trust),
            true,
            None,
            None,
            None,
            None,
            None,
        )
        .await
    });
    client.write_all(&hello_packet()).await.unwrap();
    let (ack_type, ack_payload) = read_packet(&mut client).await.unwrap();
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);
    let ack = oyna_protocol::HelloAck::decode(&ack_payload).unwrap();
    assert_eq!(ack.status, oyna_protocol::ACK_STATUS_BUSY);
    drop(client);
    let _ = server.await;

    // Case 2: ViewOnly forces view-only for Saved peer with ask_each_time = true.
    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(
        &state,
        FakePrompter {
            viewer: ViewerDecision::ViewOnly,
            ..FakePrompter::control()
        },
    );
    let (mut client, host_side) = tokio::io::duplex(8_192);
    let trust = crate::session::TrustSync {
        runtime: Arc::clone(&runtime),
        peer_key,
        approvals: None,
        is_mine: false,
        ask_each_time: true,
    };
    let server = tokio::spawn(async move {
        crate::admission::admit_and_serve_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            true,
            MediaKeys::default(),
            false,
            false,
            None,
            Some(&trust),
            true,
            None,
            None,
            None,
            None,
            None,
        )
        .await
    });
    client.write_all(&hello_packet()).await.unwrap();
    let (ack_type, ack_payload) = read_packet(&mut client).await.unwrap();
    assert_eq!(ack_type, oyna_protocol::TYPE_ACK);
    let ack = oyna_protocol::HelloAck::decode(&ack_payload).unwrap();
    assert_eq!(ack.status, 0);
    // Input is ignored because ViewOnly was chosen on the prompt.
    let click = oyna_protocol::mouse_packet(1, 50, 60, 0, 0, 0);
    client.write_all(&click).await.unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(state.pointers.lock().unwrap().is_empty());
    drop(client);
    let _ = server.await;
    let _ = (PairedPeer {
        public_key: peer_key,
        device_id: DeviceId::from_public_key(&peer_key),
        name: "x".into(),
        platform: Platform::Windows,
    },);
}

#[tokio::test]
async fn saved_peer_does_not_receive_approval_requests_can_rename_and_cannot_upgrade_tier() {
    use oyna_core::testing::MemoryKeyStore;
    use oyna_core::{DeviceKind, NameUpdate, Platform, TierUpgradeRequest};

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let id = SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("oyna-host-test-{tag}-{}-{id}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let host_dir = TempDir::new("host-upgrade");
    let host_runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            host_dir.path(),
            Arc::new(MemoryKeyStore::new()),
            "Host PC",
            Platform::Windows,
        )
        .unwrap(),
    );
    let peer_dir = TempDir::new("peer-upgrade");
    let peer_runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            peer_dir.path(),
            Arc::new(MemoryKeyStore::new()),
            "Peer Old Name",
            Platform::Linux,
        )
        .unwrap(),
    );
    let mut peer_key = [0u8; 32];
    peer_key.copy_from_slice(peer_runtime.identity().public_key());
    host_runtime
        .remember_one_off(peer_key, "Peer Old Name", Platform::Linux)
        .unwrap();

    let approvals = Arc::new(oyna_device::ApprovalHub::new(Arc::clone(&host_runtime)));
    approvals
        .request([55u8; 32], "Stranger", Platform::Windows)
        .unwrap();

    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(16_384);
    let trust = crate::session::TrustSync {
        runtime: Arc::clone(&host_runtime),
        peer_key,
        approvals: Some(Arc::clone(&approvals)),
        is_mine: false,
        ask_each_time: false,
    };
    let server = tokio::spawn(async move {
        crate::admission::admit_and_serve_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            true,
            MediaKeys::default(),
            false,
            false,
            None,
            Some(&trust),
            true,
            None,
            None,
            None,
            None,
            None,
        )
        .await
    });

    client.write_all(&hello_packet()).await.unwrap();
    // Read initial packets until Capabilities; confirm no TYPE_APPROVAL_REQUEST arrived.
    let mut saw_approval_req = false;
    for _ in 0..8 {
        let Ok(Ok((pkt_type, _))) =
            tokio::time::timeout(Duration::from_millis(150), read_packet(&mut client)).await
        else {
            break;
        };
        if pkt_type == oyna_protocol::TYPE_APPROVAL_REQUEST {
            saw_approval_req = true;
        }
        if pkt_type == oyna_protocol::PacketType::Capabilities.wire_id() {
            break;
        }
    }
    assert!(
        !saw_approval_req,
        "Saved peer must not receive TYPE_APPROVAL_REQUEST"
    );

    // Send a signed NameUpdate from peer.
    let update = NameUpdate::sign(peer_runtime.identity(), "Ali's Linux", 1).unwrap();
    client
        .write_all(&oyna_protocol::packet(
            oyna_protocol::TYPE_NAME_UPDATE,
            0,
            &update.encode(),
        ))
        .await
        .unwrap();

    // A Saved peer asks to be moved into My Devices. The host must refuse:
    // only the host's own person promotes a device (security invariant).
    let req = TierUpgradeRequest { nonce: [0x11; 16] };
    client
        .write_all(&oyna_protocol::packet(
            oyna_protocol::TYPE_TIER_UPGRADE_REQUEST,
            0,
            &req.encode(),
        ))
        .await
        .unwrap();

    let mut saw_accept = false;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(800);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok((pkt_type, _))) =
            tokio::time::timeout(Duration::from_millis(200), read_packet(&mut client)).await
            && pkt_type == oyna_protocol::TYPE_TIER_UPGRADE_ACCEPT
        {
            saw_accept = true;
            break;
        }
    }
    assert!(!saw_accept, "a peer's own request must not be accepted");

    let device = host_runtime
        .trust()
        .lock()
        .unwrap()
        .device(&peer_key)
        .unwrap()
        .clone();
    assert_eq!(device.name, "Ali's Linux");
    assert_eq!(device.kind, DeviceKind::Saved);

    drop(client);
    let _ = server.await;
}

#[tokio::test]
async fn unsolicited_tier_upgrade_accept_cannot_self_promote_saved_peer() {
    use oyna_core::testing::MemoryKeyStore;
    use oyna_core::{DeviceKind, Platform, TierUpgradeAccept};

    let pid = std::process::id();
    let host_path = std::env::temp_dir().join(format!("oyna-host-unsolicited-h-{pid}"));
    let peer_path = std::env::temp_dir().join(format!("oyna-host-unsolicited-p-{pid}"));
    let _ = std::fs::remove_dir_all(&host_path);
    let _ = std::fs::remove_dir_all(&peer_path);
    std::fs::create_dir_all(&host_path).unwrap();
    std::fs::create_dir_all(&peer_path).unwrap();

    let host_runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            &host_path,
            Arc::new(MemoryKeyStore::new()),
            "Host",
            Platform::Windows,
        )
        .unwrap(),
    );
    let peer_runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            &peer_path,
            Arc::new(MemoryKeyStore::new()),
            "Guest",
            Platform::Android,
        )
        .unwrap(),
    );
    let mut peer_key = [0u8; 32];
    peer_key.copy_from_slice(peer_runtime.identity().public_key());
    let mut host_key = [0u8; 32];
    host_key.copy_from_slice(host_runtime.identity().public_key());

    host_runtime
        .remember_one_off(peer_key, "Guest", Platform::Android)
        .unwrap();

    let state = Arc::new(FakeState::default());
    let config = test_config();
    let backends = test_backends(&state, FakePrompter::control());
    let (mut client, host_side) = tokio::io::duplex(16_384);
    let trust = crate::session::TrustSync {
        runtime: Arc::clone(&host_runtime),
        peer_key,
        approvals: None,
        is_mine: false,
        ask_each_time: false,
    };
    let server = tokio::spawn(async move {
        let _ = crate::admission::admit_and_serve_with_continuity(
            host_side,
            peer(),
            &config,
            &backends,
            true,
            MediaKeys::default(),
            false,
            false,
            None,
            Some(&trust),
            true,
            None,
            None,
            None,
            None,
            None,
        )
        .await;
    });

    client.write_all(&hello_packet()).await.unwrap();
    // Drain initial packets until Capabilities.
    loop {
        let (pkt_type, _) = read_packet(&mut client).await.unwrap();
        if pkt_type == oyna_protocol::PacketType::Capabilities.wire_id() {
            break;
        }
    }

    // Adversary forges an unsolicited TierUpgradeAccept signed with its own key.
    let forged = TierUpgradeAccept::sign(peer_runtime.identity(), &host_key, [0x99; 16]);
    client
        .write_all(&oyna_protocol::packet(
            oyna_protocol::TYPE_TIER_UPGRADE_ACCEPT,
            0,
            &forged.encode(),
        ))
        .await
        .unwrap();
    client
        .write_all(&oyna_protocol::control_packet(
            oyna_protocol::CONTROL_REQUEST_CAPABILITIES,
            0,
        ))
        .await
        .unwrap();
    let _ = tokio::time::timeout(Duration::from_millis(500), read_packet(&mut client)).await;

    let device = host_runtime
        .trust()
        .lock()
        .unwrap()
        .device(&peer_key)
        .unwrap()
        .clone();
    assert_eq!(
        device.kind,
        DeviceKind::Saved,
        "unsolicited TierUpgradeAccept must never promote a Saved peer to Personal"
    );

    drop(client);
    let _ = server.await;
    let _ = std::fs::remove_dir_all(&host_path);
    let _ = std::fs::remove_dir_all(&peer_path);
}

/// Task 29: the port that serves screens also takes Drops, and only when the
/// app gave the host a receiver. Without one it hangs up, as an older Oyna does.
mod drops {
    use oyna_core::testing::MemoryKeyStore;
    use oyna_core::{DeviceKind, PairedPeer, Platform};
    use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
    use oyna_drop::{
        DropApp, DropDevice, DropService, DropSource, DropTarget, ReceiveEvent, Receiving,
        SendCommand, SendError, send,
    };

    use super::*;

    struct NoPairing;

    impl PairingPrompt for NoPairing {
        fn confirm<'a>(
            &'a self,
            _request: PairingRequest,
        ) -> std::pin::Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
            Box::pin(async { PairingAnswer::Reject })
        }
    }

    struct Folder(std::path::PathBuf);

    impl DropApp for Folder {
        fn open_sink(&self) -> Result<Box<dyn FileSink>, String> {
            #[cfg(unix)]
            return oyna_protocol::files::fs_unix::UnixFileSink::open_in(&self.0)
                .map(|sink| Box::new(sink) as Box<dyn FileSink>)
                .map_err(|error| error.to_string());
            #[cfg(not(unix))]
            Err(format!("no test sink for {}", self.0.display()))
        }
        fn on_event(&self, _id: u64, _event: ReceiveEvent) {}
    }

    fn runtime(dir: &std::path::Path, name: &str) -> Arc<DeviceRuntime> {
        let keys = Arc::new(MemoryKeyStore::new());
        Arc::new(DeviceRuntime::open(dir, keys, name, Platform::MacOs).unwrap())
    }

    fn drop_device(runtime: &DeviceRuntime) -> DropDevice {
        DropDevice {
            identity: Arc::clone(runtime.identity()),
            trust: Arc::clone(runtime.trust()),
            name: runtime.name(),
        }
    }

    fn trust(runtime: &DeviceRuntime, other: &DeviceRuntime) -> [u8; 32] {
        let public_key = other.identity().public_key().try_into().unwrap();
        let peer = PairedPeer {
            public_key,
            device_id: other.identity().device_id(),
            name: other.name(),
            platform: Platform::MacOs,
        };
        runtime
            .trust()
            .lock()
            .unwrap()
            .add_paired_without_prompt(&peer, Platform::MacOs, DeviceKind::Personal, 1)
            .unwrap();
        public_key
    }

    struct TestAudio(Arc<AtomicBool>);
    impl crate::backend::AudioSource for TestAudio {
        fn opus_available(&self) -> bool {
            true
        }
        fn start(
            &self,
            config: crate::backend::AudioConfig,
        ) -> Result<Box<dyn crate::backend::AudioHandle>, String> {
            assert_eq!(config.mode.load(Ordering::Relaxed), 2);
            assert!(config.output.sender.is_none());
            let frame = oyna_protocol::opus_audio_packet(0, 48000, 2, 960, &[&[1, 2, 3]]);
            config.output.packet_tx.try_send(frame).unwrap();
            Ok(Box::new(TestCapture(Arc::clone(&self.0), config)))
        }
    }

    struct TestCapture(Arc<AtomicBool>, crate::backend::AudioConfig);
    impl crate::backend::AudioHandle for TestCapture {
        fn stop(self: Box<Self>) {
            assert!(self.1.stop.load(Ordering::Acquire));
            self.0.store(true, Ordering::Release);
        }
    }

    #[tokio::test]
    async fn listen_is_personal_audio_only_and_rejects_followup_input() {
        let dir = tempfile::tempdir().unwrap();
        let host = runtime(&dir.path().join("host"), "host");
        let phone = runtime(&dir.path().join("phone"), "phone");
        let key = trust(&host, &phone);
        for (mine, view_only, version) in [
            (true, false, 1),
            (false, false, 1),
            (true, true, 1),
            (true, false, 2),
        ] {
            let state = Arc::new(FakeState::default());
            let stopped = Arc::new(AtomicBool::new(false));
            let mut backends = test_backends(&state, FakePrompter::control());
            backends.audio = Some(Arc::new(TestAudio(Arc::clone(&stopped))));
            let trust = crate::session::TrustSync {
                runtime: Arc::clone(&host),
                peer_key: key,
                approvals: None,
                is_mine: mine,
                ask_each_time: false,
            };
            let (mut client, stream) = tokio::io::duplex(4096);
            let server = tokio::spawn(async move {
                crate::session::serve_client(
                    stream,
                    peer(),
                    &test_config(),
                    &backends,
                    ViewerAccess::new(view_only, Instant::now()),
                    MediaKeys::default(),
                    Some(&trust),
                )
                .await
            });
            let kind = oyna_protocol::TYPE_LISTEN;
            client
                .write_all(&oyna_protocol::packet(kind, 0, &[version]))
                .await
                .unwrap();
            let allowed = mine && !view_only && version == 1;
            if allowed {
                assert_eq!(next_packet(&mut client).await, (kind, vec![1]));
                assert_eq!(next_packet(&mut client).await.0, oyna_protocol::TYPE_AUDIO);
                client.write_all(&hello_packet()).await.unwrap();
            }
            assert!(
                tokio::time::timeout(Duration::from_secs(2), server)
                    .await
                    .unwrap()
                    .unwrap()
                    .is_err()
            );
            assert_eq!(state.opened.load(Ordering::Relaxed), 0);
            assert_eq!(state.codec_probes.load(Ordering::Relaxed), 0);
            assert_eq!(stopped.load(Ordering::Acquire), allowed);
        }
    }

    async fn drop_on_a_host(receives: bool) -> (Result<u16, SendError>, Option<Vec<u8>>) {
        let dirs = [(); 3].map(|()| tempfile::tempdir().unwrap());
        let host = runtime(dirs[0].path(), "Mac");
        let phone = runtime(dirs[1].path(), "iPhone");
        let host_key = trust(&phone, &host);
        trust(&host, &phone);

        let service = DropService::new(
            drop_device(&host),
            Arc::new(Folder(dirs[2].path().to_path_buf())),
        );
        service.set_receiving(Receiving::Known);
        let mut backends = test_backends(&Arc::default(), FakePrompter::control());
        backends.drops = receives.then_some(service);

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|socket| socket.local_addr())
            .unwrap()
            .port();
        let mut config = test_config();
        config.port = port;
        config.device = Some(Arc::new(HostAcceptor::new(host, None, Arc::new(NoPairing))));
        let (_stop, shutdown) = tokio::sync::watch::channel(false);
        let engine = tokio::spawn(crate::engine::run_with_shutdown(config, backends, shutdown));
        while tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let (commands, queue) = mpsc::channel(4);
        let files = vec![DropSource {
            name: "a.txt".into(),
            size: 5,
            bytes: Box::new(&b"hello"[..]),
        }];
        commands.send(SendCommand::Files(files)).await.unwrap();
        let result = send(
            &drop_device(&phone),
            ("127.0.0.1", port),
            DropTarget::Trusted(host_key),
            queue,
            |_| {},
        )
        .await;
        engine.abort();
        (result, std::fs::read(dirs[2].path().join("a.txt")).ok())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_host_with_a_receiver_saves_a_drop() {
        let (result, saved) = drop_on_a_host(true).await;
        assert_eq!(result.unwrap(), 1);
        assert_eq!(saved.as_deref(), Some(&b"hello"[..]));
    }

    #[tokio::test]
    async fn a_host_without_one_hangs_up() {
        let (result, saved) = drop_on_a_host(false).await;
        assert!(
            matches!(result, Err(SendError::Connection(_))),
            "{result:?}"
        );
        assert_eq!(saved, None);
    }
}

#[derive(Debug, Default)]
struct SentFilesObserver {
    outcomes: Mutex<Vec<crate::SendFilesOutcome>>,
}

impl crate::observer::HostObserver for SentFilesObserver {
    fn files_sent(&self, _peer: SocketAddr, outcome: &crate::SendFilesOutcome) {
        if let Ok(mut outcomes) = self.outcomes.lock() {
            outcomes.push(outcome.clone());
        }
    }
}

/// Reads until a packet of `kind` arrives, skipping media and pongs.
async fn next_of_kind<S>(stream: &mut S, kind: u8) -> Vec<u8>
where
    S: AsyncRead + Unpin,
{
    loop {
        let (got, payload) = next_packet(stream).await;
        if got == kind {
            return payload;
        }
    }
}

/// A paired device turns clipboard sync on, gets the host's text at once and
/// every later copy, its own writes do not bounce back, and files picked on
/// the host arrive through the receiver the phones use.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_paired_device_syncs_the_clipboard_and_receives_files() {
    use oyna_core::Platform;
    use oyna_core::testing::MemoryKeyStore;
    use oyna_protocol::files::{FileReceiver, FileSink, SinkError};

    #[derive(Debug, Default)]
    struct Saved(Vec<(String, Vec<u8>)>);
    impl FileSink for Saved {
        fn begin(&mut self, _transfer: u32, _index: u16, name: &str) -> Result<(), SinkError> {
            self.0.push((name.to_owned(), Vec::new()));
            Ok(())
        }
        fn write(&mut self, _index: u16, bytes: &[u8]) -> Result<(), SinkError> {
            if let Some((_, data)) = self.0.last_mut() {
                data.extend_from_slice(bytes);
            }
            Ok(())
        }
        fn finish(&mut self, _index: u16, _size: u64) -> Result<String, SinkError> {
            Ok(self
                .0
                .last()
                .map_or_else(String::new, |(name, _)| name.clone()))
        }
        fn abort(&mut self) {}
        fn free_bytes(&self) -> u64 {
            u64::MAX / 2
        }
    }

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "oyna-host-test-sync-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let picked = dir.join("photo.jpg");
    let photo: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&picked, &photo).unwrap();

    let runtime = Arc::new(
        oyna_device::DeviceRuntime::open(
            &dir.join("host"),
            Arc::new(MemoryKeyStore::new()),
            "Host Mac",
            Platform::MacOs,
        )
        .unwrap(),
    );
    let peer_key = [9u8; 32];
    runtime
        .remember_one_off(peer_key, "Abu's iPhone", Platform::Ios)
        .unwrap();

    let state = Arc::new(FakeState::default());
    *state.clipboard.lock().unwrap() = "from the mac".to_owned();
    let observer = Arc::new(SentFilesObserver::default());
    let mut backends = test_backends(&state, FakePrompter::control());
    backends.observer = Arc::clone(&observer) as Arc<dyn crate::observer::HostObserver>;
    let coordinator = Arc::new(crate::SessionCoordinator::new());
    let config = test_config();
    let (mut client, host_side) = tokio::io::duplex(1 << 20);
    let server = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        let coordinator = Arc::clone(&coordinator);
        async move {
            let trust = crate::session::TrustSync {
                runtime,
                peer_key,
                approvals: None,
                is_mine: true,
                ask_each_time: false,
            };
            let mut access = ViewerAccess::new(false, Instant::now());
            access.grant_files();
            crate::session::serve_client_with_continuity(
                host_side,
                peer(),
                &config,
                &backends,
                access,
                MediaKeys::default(),
                Some(&trust),
                Some(&coordinator),
                None,
                Some(crate::takeover::ActiveSessionInfo {
                    peer_name: "Abu's iPhone".to_owned(),
                    peer_key,
                    is_owner: true,
                }),
                None,
            )
            .await
        }
    });

    client.write_all(&hello_packet()).await.unwrap();
    let caps = next_of_kind(
        &mut client,
        oyna_protocol::PacketType::Capabilities.wire_id(),
    )
    .await;
    let caps = String::from_utf8(caps).unwrap();
    assert!(caps.contains("\"clipboardSync\""), "{caps}");
    assert!(caps.contains("\"sendFiles\""), "{caps}");

    // Turning sync on sends what the host has now.
    client
        .write_all(&control(oyna_protocol::CONTROL_CLIPBOARD_SYNC, 1))
        .await
        .unwrap();
    let frame = loop {
        let (kind, payload) = next_packet(&mut client).await;
        if kind == oyna_protocol::TYPE_CLIPBOARD {
            break payload;
        }
    };
    assert_eq!(frame, b"from the mac");

    // A copy on the host follows by itself.
    *state.clipboard.lock().unwrap() = "copied later".to_owned();
    let frame = next_of_kind(&mut client, oyna_protocol::TYPE_CLIPBOARD).await;
    assert_eq!(frame, b"copied later");

    // The phone's own text lands and is not sent back.
    client
        .write_all(&oyna_protocol::clipboard_packet("from the phone"))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    client.write_all(&ping_packet(1)).await.unwrap();
    loop {
        let (kind, payload) = next_packet(&mut client).await;
        assert_ne!(
            (kind, payload.as_slice()),
            (oyna_protocol::TYPE_CLIPBOARD, b"from the phone".as_slice()),
            "the viewer's own text must not bounce back"
        );
        if kind == TYPE_PONG {
            break;
        }
    }
    assert_eq!(*state.clipboard.lock().unwrap(), "from the phone");

    // Files are refused until the viewer says it can take them.
    coordinator.send_files(vec![picked.clone()]).unwrap();
    client.write_all(&ping_packet(2)).await.unwrap();
    sync(&mut client).await;
    assert_eq!(
        observer.outcomes.lock().unwrap().as_slice(),
        &[crate::SendFilesOutcome::Refused(
            crate::SendRefusal::NotSupported
        )]
    );

    client
        .write_all(&control(oyna_protocol::CONTROL_RECEIVE_FILES, 1))
        .await
        .unwrap();
    client.write_all(&ping_packet(3)).await.unwrap();
    sync(&mut client).await;
    let name = coordinator.send_files(vec![picked.clone()]).unwrap();
    assert_eq!(name, "Abu's iPhone");

    let mut receiver = FileReceiver::new(oyna_protocol::files::FileLimits::default());
    let mut sink = Saved::default();
    loop {
        let (kind, payload) = next_packet(&mut client).await;
        if !matches!(
            kind,
            oyna_protocol::TYPE_FILE_OFFER
                | oyna_protocol::TYPE_FILE_DATA
                | oyna_protocol::TYPE_FILE_CANCEL
        ) {
            continue;
        }
        let id = oyna_protocol::files::codec::peek_transfer_id(&payload).unwrap();
        assert!(oyna_protocol::files::is_host_transfer(id));
        let mut done = false;
        for out in receiver.on_packet(kind, &payload, &mut sink) {
            done |= out.kind == oyna_protocol::PacketType::FileDone;
            client.write_all(&out.frame()).await.unwrap();
        }
        if done {
            break;
        }
    }
    assert_eq!(sink.0, vec![("photo.jpg".to_owned(), photo)]);
    for _ in 0..50 {
        if observer.outcomes.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        observer.outcomes.lock().unwrap().get(1),
        Some(&crate::SendFilesOutcome::Sent { saved: 1, total: 1 })
    );

    drop(client);
    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// On a Mac a pad types and clicks, so a controller-only guest's pad would be
/// keyboard control by another name. The guest is offered no pad there and its
/// snapshots are dropped, while a viewer with control plays as usual.
#[test]
fn a_pad_that_types_needs_keyboard_permission() {
    use oyna_protocol::gamepad::{GamepadState, PAD_A};
    use oyna_protocol::input_udp::InputEvent;

    let feed = |access: ViewerAccess| {
        let state = Arc::new(FakeState::default());
        let input: crate::input_udp::SharedInput = Mutex::new((
            Box::new(FakeInputSink(Arc::clone(&state))) as Box<dyn InputSink>,
            crate::input_udp::InputPipeline::new(),
        ));
        let source = crate::pad_keys::KeyboardPads::new(Arc::new(FakeInput(Arc::clone(&state))));
        let pads = crate::gamepad::gamepads_from(&source);
        let now = Instant::now();
        assert!(pads.lock().expect("pads").acts_as_keyboard());
        pads.lock()
            .expect("pads")
            .attach(7, 0, oyna_protocol::PadKind::Touch, "touch", now);
        let jump = GamepadState {
            buttons: PAD_A,
            ..GamepadState::neutral(0)
        };
        crate::session::feed_input_batch(
            &input,
            &pads,
            &crate::input_tag::InputTag::new(),
            7,
            "127.0.0.1:0".parse().expect("peer"),
            false,
            access,
            &[(0, InputEvent::Gamepad { state: jump })],
            now,
        );
        state.keys.lock().expect("keys").clone()
    };

    let now = Instant::now();
    let mut guest = ViewerAccess::new(false, now);
    guest.mark_controller_only();
    assert!(
        feed(guest).is_empty(),
        "a controller-only guest cannot type through a pad"
    );
    assert!(
        !feed(ViewerAccess::new(false, now)).is_empty(),
        "a viewer with control plays with its pad"
    );
    assert!(
        feed(ViewerAccess::new(true, now)).is_empty(),
        "a view-only viewer never plays"
    );
}
