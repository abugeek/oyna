//! A fake platform behind the real host engine.
//!
//! The engine, admission, session loop, OYN1 framing, capabilities, OYN2
//! sender, ABR and input dispatch are `crates/host`'s own code. Only the four
//! operating-system edges are replaced: capture/encode replays a tiny clip on a
//! thread, input records instead of posting events, audio emits a synthetic
//! 20 ms packet stream, and the clock is the process's monotonic clock. That is
//! enough to serve a viewer on a locked screen, over SSH, or in CI.
//!
//! This module is shared by every integration test, so it allows dead code for
//! the helpers a given test does not need.

#![allow(dead_code)]
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
use oyna_host_engine::FileSinkSource;
use oyna_host_engine::{
    AudioConfig, AudioHandle, AudioSource, Backends, CaptureConfig, CaptureHandle, CaptureTarget,
    Clipboard, DisplayInfo, DisplaySource, EncodedFrame, EngineConfig, FrameSink, GamepadSink,
    GamepadSource, HostClock, HostPrompter, InputSink, InputSource, NoopObserver, OneOffDecision,
    PromptFuture, RumbleCallback, ViewerDecision, WakeSource, run_with_shutdown,
};
use oyna_pairing::{HostIdentity, accept_paired, open_paired};
use oyna_protocol::{
    AudioEncoding, AudioMode, HEADER_SIZE, Hello, TYPE_ACK, TYPE_HELLO, audio_packet,
    decode_header, opus_audio_packet,
};
use oyna_transport::codec::{Codec, CodecSet};
use oyna_viewer::{
    AccessUnit, AudioPacket, CloseReason, HostFeatures, ModeSource, ResumeProgress, SessionMode,
    SessionSink, StreamInfo,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

/// Two Opus-shaped frames; the viewer only splits and forwards them.
pub(crate) const OPUS_FRAMES: [&[u8]; 2] = [&[0xF8, 0xFF, 0xFE], &[0xF8, 0xFF, 0x00]];

/// One frame of the replay clip.
#[derive(Debug, Clone)]
pub(crate) struct ClipFrame {
    pub(crate) keyframe: bool,
    pub(crate) data: Vec<u8>,
}

/// A keyframe carrying SPS, PPS and an IDR slice, then two delta frames.
pub(crate) fn clip() -> Vec<ClipFrame> {
    vec![
        ClipFrame {
            keyframe: true,
            data: vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1F, 0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80, 0, 0, 0, 1,
                0x65, 0x88, 0x84,
            ],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x02],
        },
        ClipFrame {
            keyframe: false,
            data: vec![0, 0, 0, 1, 0x41, 0x9A, 0x04],
        },
    ]
}

/// Counters a test can assert on.
#[derive(Debug, Default)]
pub(crate) struct FakeState {
    pub(crate) opened: AtomicUsize,
    pub(crate) reconfigured: AtomicUsize,
    pub(crate) keyframes: AtomicUsize,
    pub(crate) bitrate_bps: AtomicU32,
    pub(crate) fps: AtomicU32,
}

/// The host's monotonic clock; the replay's timestamps use the same one.
#[derive(Debug)]
pub(crate) struct FakeClock {
    origin: Instant,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl HostClock for FakeClock {
    fn now_us(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_micros()).unwrap_or(u64::MAX)
    }
}

struct FakeDisplay {
    clip: Arc<Vec<ClipFrame>>,
    width: u32,
    height: u32,
    clock: Arc<FakeClock>,
    state: Arc<FakeState>,
}

impl DisplaySource for FakeDisplay {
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
        self.state.opened.fetch_add(1, Ordering::Relaxed);
        let stop = Arc::clone(&config.stop);
        let thread_stop = Arc::clone(&stop);
        let force = Arc::clone(&config.force_keyframe);
        let thread_force = Arc::clone(&force);
        let clip = Arc::clone(&self.clip);
        let clock = Arc::clone(&self.clock);
        let state = Arc::clone(&self.state);
        let period = Duration::from_micros(1_000_000 / u64::from(config.fps.max(1)));
        std::thread::spawn(move || {
            let mut pts_us = 0u64;
            let mut index = 0usize;
            while !thread_stop.load(Ordering::Relaxed) {
                let Some(frame) = clip.get(index % clip.len()) else {
                    break;
                };
                let keyframe = frame.keyframe || thread_force.swap(false, Ordering::Relaxed);
                let now = clock.now_us();
                sink.on_encoded(EncodedFrame {
                    data: &frame.data,
                    keyframe,
                    pts_us,
                    capture_host_us: now,
                    send_host_us: now.saturating_add(500),
                });
                pts_us = pts_us.saturating_add(20_000);
                index = index.wrapping_add(1);
                std::thread::sleep(period);
            }
        });
        Ok(Box::new(FakeCapture { stop, force, state }))
    }
}

struct FakeCapture {
    stop: Arc<AtomicBool>,
    force: Arc<AtomicBool>,
    state: Arc<FakeState>,
}

impl CaptureHandle for FakeCapture {
    fn reconfigure(&mut self, target: CaptureTarget) {
        self.state.reconfigured.fetch_add(1, Ordering::Relaxed);
        self.state
            .bitrate_bps
            .store(target.bitrate_bps, Ordering::Relaxed);
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        self.state.bitrate_bps.store(bitrate_bps, Ordering::Relaxed);
    }

    fn set_fps(&mut self, fps: u32) {
        self.state.fps.store(fps, Ordering::Relaxed);
    }

    fn request_keyframe(&mut self) {
        self.state.keyframes.fetch_add(1, Ordering::Relaxed);
        self.force.store(true, Ordering::Relaxed);
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Records injected input instead of posting operating-system events.
#[derive(Debug, Clone, Default)]
pub(crate) struct Recorder {
    events: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    pub(crate) fn events(&self) -> Vec<String> {
        self.events.lock().map_or_default(|events| events.clone())
    }
}

impl InputSource for Recorder {
    fn open(&self, width: u32, height: u32) -> Box<dyn InputSink> {
        Box::new(RecordingInput {
            width,
            height,
            events: Arc::clone(&self.events),
        })
    }
}

struct RecordingInput {
    width: u32,
    height: u32,
    events: Arc<Mutex<Vec<String>>>,
}

impl RecordingInput {
    fn record(&self, event: String) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

impl InputSink for RecordingInput {
    fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        assert!(x <= self.width as u16 && y <= self.height as u16);
        self.record(format!("pointer {buttons} {x} {y}"));
    }

    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, scroll_x: i16, scroll_y: i16) {
        self.record(format!(
            "relative {buttons} {dx} {dy} {scroll_x} {scroll_y}"
        ));
    }

    fn scroll(&mut self, scroll_x: i16, scroll_y: i16) {
        self.record(format!("scroll {scroll_x} {scroll_y}"));
    }

    fn key(&mut self, down: bool, keysym: u32) {
        self.record(format!("key {down} {keysym:#x}"));
    }

    fn touch(&mut self, event: &oyna_protocol::TouchEvent) {
        self.record(format!(
            "touch {} {} {} {}",
            event.action, event.touch_id, event.x, event.y
        ));
        let buttons = u8::from(event.action == 0 || event.action == 1);
        self.pointer(buttons, event.x, event.y);
    }

    fn pen(&mut self, event: &oyna_protocol::PenEvent) {
        self.record(format!(
            "pen {} {} {} {}",
            event.action, event.pressure, event.x, event.y
        ));
        let buttons = u8::from(event.action == 0 || event.action == 1);
        self.pointer(buttons, event.x, event.y);
    }

    fn release_all(&mut self) {
        self.record("release_all".to_owned());
    }
}

/// A virtual-pad sink that records instead of injecting (Phase 3 plan 03).
///
/// The host's slot map, keep-alive expiry and rumble routing are the engine's
/// own code; only the driver edge is replaced, so a test sees exactly what a
/// game would.
pub(crate) struct RecordingGamepads {
    events: Arc<Mutex<Vec<String>>>,
    /// The engine's rumble callback, once a session opened the sink.
    rumble: Arc<Mutex<Option<RumbleCallback>>>,
}

impl Default for RecordingGamepads {
    fn default() -> Self {
        Self {
            events: Arc::new(Mutex::new(Vec::new())),
            rumble: Arc::new(Mutex::new(None)),
        }
    }
}

impl std::fmt::Debug for RecordingGamepads {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordingGamepads")
            .field("events", &self.events())
            .finish_non_exhaustive()
    }
}

impl RecordingGamepads {
    pub(crate) fn events(&self) -> Vec<String> {
        self.events.lock().map_or_default(|events| events.clone())
    }

    /// Fires the engine's rumble callback, as a game's driver would.
    pub(crate) fn rumble(&self, slot: u8, low: u16, high: u16) {
        let callback = self
            .rumble
            .lock()
            .ok()
            .and_then(|callback| callback.clone());
        if let Some(callback) = callback {
            callback(slot, low, high);
        }
    }
}

impl GamepadSource for RecordingGamepads {
    fn open(&self, rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        if let Ok(mut slot) = self.rumble.lock() {
            *slot = Some(rumble);
        }
        Box::new(RecordingGamepadSink {
            events: Arc::clone(&self.events),
        })
    }
}

struct RecordingGamepadSink {
    events: Arc<Mutex<Vec<String>>>,
}

impl RecordingGamepadSink {
    fn record(&self, event: String) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

impl GamepadSink for RecordingGamepadSink {
    fn attach(&mut self, slot: u8, kind: oyna_protocol::PadKind, name: &str) -> bool {
        self.record(format!("attach {slot} {} {name}", kind.wire_id()));
        true
    }

    fn update(&mut self, slot: u8, state: &oyna_protocol::GamepadState) {
        self.record(format!(
            "update {slot} {:#x} {} {} {} {} {} {}",
            state.buttons,
            state.left_trigger,
            state.right_trigger,
            state.left_stick_x,
            state.left_stick_y,
            state.right_stick_x,
            state.right_stick_y
        ));
    }

    fn detach(&mut self, slot: u8) {
        self.record(format!("detach {slot}"));
    }
}

#[derive(Debug, Default)]
pub(crate) struct FakeClipboard {
    text: Mutex<String>,
    picture: Mutex<Option<Vec<u8>>>,
}
impl FakeClipboard {
    pub(crate) fn new(text: &str) -> Self {
        Self {
            text: Mutex::new(text.to_owned()),
            picture: Mutex::new(None),
        }
    }

    /// The picture the host clipboard holds now.
    pub(crate) fn picture(&self) -> Option<Vec<u8>> {
        self.picture.lock().ok().and_then(|picture| picture.clone())
    }

    /// What the host clipboard holds now.
    fn text(&self) -> String {
        self.text.lock().map_or_default(|text| text.clone())
    }
}

impl Clipboard for FakeClipboard {
    fn read_text(&self) -> Option<String> {
        self.text.lock().ok().map(|text| text.clone())
    }

    fn write_text(&self, text: &str) -> bool {
        match self.text.lock() {
            Ok(mut slot) => {
                text.clone_into(&mut slot);
                true
            }
            Err(_) => false,
        }
    }

    fn change_count(&self) -> Option<u64> {
        Some(0)
    }

    fn carries_pictures(&self) -> bool {
        true
    }

    fn read_picture(&self) -> Option<Vec<u8>> {
        self.picture()
    }

    fn write_picture(&self, picture: &[u8]) -> bool {
        if let (Ok(mut text), Ok(mut slot)) = (self.text.lock(), self.picture.lock()) {
            text.clear();
            *slot = Some(picture.to_vec());
        }
        true
    }
}

struct FakePrompter;

impl HostPrompter for FakePrompter {
    fn confirm_viewer(&self, _peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async { ViewerDecision::Control })
    }

    fn ask_one_off(&self, _peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async { OneOffDecision::Deny })
    }

    fn ask_remember(&self, _peer: SocketAddr) -> PromptFuture<'_, bool> {
        Box::pin(async { false })
    }
}

/// A synthetic 20 ms audio stream that follows control 21, over TCP.
///
/// It deliberately ignores the OYN2 sender: the viewer's TCP reader always
/// carries audio, so this exercises the packet parsing without needing a real
/// Opus encoder.
struct FakeAudio;

impl AudioSource for FakeAudio {
    fn opus_available(&self) -> bool {
        true
    }

    fn start(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String> {
        let stop = Arc::clone(&config.stop);
        let thread_stop = Arc::clone(&stop);
        let mode = Arc::clone(&config.mode);
        let packet_tx = config.output.packet_tx.clone();
        std::thread::spawn(move || {
            let mut pts_us = 0u64;
            while !thread_stop.load(Ordering::Relaxed) {
                match AudioMode::from_u8(mode.load(Ordering::Relaxed)) {
                    AudioMode::Off => {}
                    AudioMode::Pcm => {
                        let mut pcm = Vec::with_capacity(960 * 2 * 2);
                        for sample in 0..960i16 {
                            pcm.extend_from_slice(&(sample * 8).to_le_bytes());
                            pcm.extend_from_slice(&(sample * 8).to_le_bytes());
                        }
                        if packet_tx
                            .blocking_send(audio_packet(pts_us, 48_000, 2, &pcm))
                            .is_err()
                        {
                            break;
                        }
                    }
                    AudioMode::Opus => {
                        if packet_tx
                            .blocking_send(opus_audio_packet(pts_us, 48_000, 2, 960, &OPUS_FRAMES))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                pts_us = pts_us.saturating_add(20_000);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Ok(Box::new(FakeAudioHandle { stop }))
    }
}

struct FakeAudioHandle {
    stop: Arc<AtomicBool>,
}

impl AudioHandle for FakeAudioHandle {
    fn stop(self: Box<Self>) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What a host test runs.
#[derive(Default, Clone)]
pub(crate) struct HostOptions {
    pub(crate) view_only: bool,
    pub(crate) audio: bool,
    pub(crate) device: Option<Arc<oyna_device::HostAcceptor>>,
    /// Path of a long pairing code (`--pairing-key-file`).
    pub(crate) pinned_code: Option<String>,
    /// Text the host clipboard starts with.
    pub(crate) clipboard: String,
    /// Where file transfers land. `None` advertises no file capability, which
    /// is the shape of a host that refuses files.
    pub(crate) files_dir: Option<std::path::PathBuf>,
    /// Number of concurrent viewer slots. Defaults to 2 so the loopback readiness
    /// probe doesn't race the first real viewer.
    pub(crate) max_viewers: Option<usize>,
    /// Optional custom prompter for consent / cast switch tests.
    pub(crate) prompter: Option<Arc<dyn HostPrompter>>,
    /// Install a recording virtual-pad sink, so the host advertises `gamepad`
    /// and a viewer can attach pads (Phase 3 plan 03).
    pub(crate) gamepads: bool,
    /// Install a cursor source the test can flip, so the host advertises
    /// `cursor` and reports when a game takes the mouse (Phase 3 plan 07 M6).
    pub(crate) cursor: Option<Arc<FakeCursor>>,
}

/// A cursor source a test can flip.
#[derive(Debug, Default)]
pub(crate) struct FakeCursor {
    state: std::sync::Mutex<oyna_host_engine::CursorState>,
}

impl FakeCursor {
    pub(crate) fn set(&self, visible: bool, clipped: bool) {
        if let Ok(mut state) = self.state.lock() {
            *state = oyna_host_engine::CursorState { visible, clipped };
        }
    }
}

impl oyna_host_engine::CursorSource for FakeCursor {
    fn cursor(&self) -> Option<oyna_host_engine::CursorState> {
        self.state.lock().ok().map(|state| *state)
    }
}

/// A running host on loopback.
pub(crate) struct Host {
    pub(crate) port: u16,
    pub(crate) state: Arc<FakeState>,
    pub(crate) recorder: Arc<Recorder>,
    pub(crate) gamepads: Arc<RecordingGamepads>,
    clipboard: Arc<FakeClipboard>,
    shutdown: watch::Sender<bool>,
}

impl Host {
    /// Input events the engine injected, in order.
    pub(crate) fn input_events(&self) -> Vec<String> {
        self.recorder.events()
    }

    /// What the host clipboard holds now.
    pub(crate) fn clipboard_text(&self) -> String {
        self.clipboard.text()
    }

    /// The picture the host clipboard holds now.
    pub(crate) fn clipboard_picture(&self) -> Option<Vec<u8>> {
        self.clipboard.picture()
    }

    /// What the virtual-pad sink was told, in order.
    pub(crate) fn pad_events(&self) -> Vec<String> {
        self.gamepads.events()
    }

    /// Asks the game for rumble on `slot`, as a real pad's driver would.
    pub(crate) fn rumble(&self, slot: u8, low: u16, high: u16) {
        self.gamepads.rumble(slot, low, high);
    }

    /// Stops the listener. Sessions already accepted keep their socket, exactly
    /// as the real engine's shutdown behaves.
    pub(crate) async fn stop(self) {
        self.shutdown.send(true).expect("shutdown signal");
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

/// A port nothing is bound to.
pub(crate) fn free_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind probe");
    listener.local_addr().expect("local addr").port()
}

pub(crate) fn config(port: u16, options: &HostOptions) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 60,
        bitrate_kbps: 8_000,
        monitor: 0,
        // Two slots: the readiness probe's connection may still be releasing
        // its slot when the real viewer connects.
        max_viewers: options.max_viewers.unwrap_or(2),
        require_consent: false,
        view_only: options.view_only,
        headless: false,
        opus: options.audio,
        audio_bitrate_kbps: 192,
        audio_redundancy: 0,
        encode_quality: false,
        log_input: false,
        pairing_key_file: options.pinned_code.clone(),
        device: options.device.clone(),
        approvals: None,
        instance_name: "viewer-test host".to_owned(),
        platform: "test".to_owned(),
    }
}

pub(crate) fn backends(
    options: &HostOptions,
    state: Arc<FakeState>,
    recorder: Arc<Recorder>,
    clipboard: Arc<FakeClipboard>,
    gamepads: &RecordingGamepads,
) -> Backends {
    let clock = Arc::new(FakeClock::new());
    Backends {
        display: Arc::new(FakeDisplay {
            clip: Arc::new(clip()),
            width: 1280,
            height: 720,
            clock: Arc::clone(&clock),
            state,
        }),
        input: recorder,
        gamepads: if options.gamepads {
            Arc::new(Mutex::new(oyna_host_engine::PadSlots::open(gamepads)))
        } else {
            oyna_host_engine::no_gamepads()
        },
        audio: options
            .audio
            .then(|| Arc::new(FakeAudio) as Arc<dyn AudioSource>),
        audio_mute: None,
        clipboard,
        files: {
            #[cfg(unix)]
            {
                options.files_dir.as_ref().map(|directory| {
                    Arc::new(RealFileSinks(directory.clone())) as Arc<dyn FileSinkSource>
                })
            }
            #[cfg(not(unix))]
            {
                let _ = &options.files_dir;
                None
            }
        },
        advertiser: None,
        clock,
        prompter: options
            .prompter
            .clone()
            .unwrap_or_else(|| Arc::new(FakePrompter)),
        observer: Arc::new(NoopObserver),
        // The engine tests do not need assertions; the window between a
        // session starting and stopping is microseconds of test time.
        power: None,
        // The platform can enumerate interfaces. Only a trusted device session
        // may see them, which is what the device-TLS test asserts.
        wake: Some(Arc::new(FakeWake)),
        permissions: None,
        fullscreen: None,
        display_selector: None,
        drops: None,
        cursor: options
            .cursor
            .clone()
            .map(|cursor| cursor as Arc<dyn oyna_host_engine::CursorSource>),
        coordinator: None,
    }
}

/// Two interfaces a fake Mac is wakeable on.
#[derive(Debug)]
pub(crate) struct FakeWake;

impl WakeSource for FakeWake {
    fn interfaces(&self) -> Vec<oyna_protocol::WakeInterface> {
        vec![oyna_protocol::WakeInterface {
            mac: [0x3c, 0x22, 0xfb, 0x12, 0x34, 0x56],
            broadcast: [192, 168, 1, 255],
        }]
    }
}

/// The real Unix sink, writing into the tempdir the test chose.
///
/// The engine, the receiver, the `openat`/`O_NOFOLLOW` sink and the collision
/// naming are all production code; only the destination differs from
/// `~/Downloads/Oyna`.
#[cfg(unix)]
#[derive(Debug)]
struct RealFileSinks(std::path::PathBuf);

#[cfg(unix)]
impl FileSinkSource for RealFileSinks {
    fn open(&self) -> Result<Box<dyn oyna_protocol::FileSink>, String> {
        oyna_protocol::files::fs_unix::UnixFileSink::open_in_with(&self.0, false)
            .map(|sink| Box::new(sink) as Box<dyn oyna_protocol::FileSink>)
            .map_err(|error| error.to_string())
    }
}

/// Starts the real engine on any free port.
pub(crate) async fn start_host(options: HostOptions) -> Host {
    start_host_at(free_port(), options).await
}

/// Starts the real engine on `port`.
pub(crate) async fn start_host_at(port: u16, options: HostOptions) -> Host {
    let state = Arc::new(FakeState::default());
    let recorder = Arc::new(Recorder::default());
    let clipboard = Arc::new(FakeClipboard::new(&options.clipboard));
    let gamepads = Arc::new(RecordingGamepads::default());
    let backends = backends(
        &options,
        Arc::clone(&state),
        Arc::clone(&recorder),
        Arc::clone(&clipboard),
        &gamepads,
    );
    let (shutdown, shutdown_rx) = watch::channel(false);
    let engine_config = config(port, &options);
    tokio::spawn(async move {
        run_with_shutdown(engine_config, backends, shutdown_rx)
            .await
            .expect("the engine stops without an error");
    });
    for _ in 0..150 {
        if tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    Host {
        port,
        state,
        recorder,
        gamepads,
        clipboard,
        shutdown,
    }
}

/// One access unit the sink received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VideoRecord {
    pub(crate) pts_us: u64,
    pub(crate) keyframe: bool,
    pub(crate) data: Vec<u8>,
}

/// One audio packet the sink received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AudioRecord {
    pub(crate) pts_us: u64,
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    pub(crate) encoding: AudioEncoding,
    pub(crate) samples_per_frame: u16,
    pub(crate) data: Vec<u8>,
}

/// Everything a [`RecordingSink`] saw.
#[derive(Debug, Default, Clone)]
pub(crate) struct Collected {
    pub(crate) info: Option<StreamInfo>,
    pub(crate) features: Option<HostFeatures>,
    pub(crate) video: Vec<VideoRecord>,
    pub(crate) audio: Vec<AudioRecord>,
    pub(crate) clipboard: Vec<String>,
    pub(crate) clipboard_pictures: Vec<(Vec<u8>, bool)>,
    pub(crate) notices: Vec<String>,
    /// Resume progress, in the order the resumer reported it.
    pub(crate) resume: Vec<ResumeProgress>,
    /// Rumble the host asked for, as `(pad, low, high)`.
    pub(crate) rumble: Vec<(u8, u16, u16)>,
    /// Session mode changes the host confirmed, as `(mode, source)`.
    pub(crate) modes: Vec<(SessionMode, ModeSource)>,
    /// Every `on_cursor_captured` the host caused, in order.
    pub(crate) cursor_captured: Vec<bool>,
    pub(crate) closed: Option<CloseReason>,
}

/// A sink that records callbacks so a test can assert on them.
#[derive(Debug, Default)]
pub(crate) struct RecordingSink {
    seen: Mutex<Collected>,
}

impl RecordingSink {
    /// A copy of what arrived so far.
    pub(crate) fn snapshot(&self) -> Collected {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Waits until `predicate` holds, failing with the collected state.
    pub(crate) async fn wait_for<F>(&self, what: &str, predicate: F) -> Collected
    where
        F: Fn(&Collected) -> bool,
    {
        self.wait_for_within(what, Duration::from_secs(10), predicate)
            .await
    }

    /// [`RecordingSink::wait_for`] with an explicit budget, for a test that
    /// deliberately outlasts the resume window.
    pub(crate) async fn wait_for_within<F>(
        &self,
        what: &str,
        timeout: Duration,
        predicate: F,
    ) -> Collected
    where
        F: Fn(&Collected) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            let snapshot = self.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; received {snapshot:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl SessionSink for RecordingSink {
    fn on_cursor_captured(&self, captured: bool) {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cursor_captured
            .push(captured);
    }

    fn on_mode(&self, mode: SessionMode, source: ModeSource) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.modes.push((mode, source));
        }
    }

    fn on_rumble(&self, pad: u8, low: u16, high: u16) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.rumble.push((pad, low, high));
        }
    }

    fn on_info(&self, info: &StreamInfo) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.info = Some(*info);
        }
    }

    fn on_video(&self, frame: AccessUnit<'_>) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.video.push(VideoRecord {
                pts_us: frame.pts_us,
                keyframe: frame.keyframe,
                data: frame.data.to_vec(),
            });
        }
    }

    fn on_audio(&self, packet: AudioPacket<'_>) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.audio.push(AudioRecord {
                pts_us: packet.pts_us,
                sample_rate: packet.sample_rate,
                channels: packet.channels,
                encoding: packet.encoding,
                samples_per_frame: packet.samples_per_frame,
                data: packet.data.to_vec(),
            });
        }
    }

    fn on_clipboard(&self, text: &str) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.clipboard.push(text.to_owned());
        }
    }

    fn takes_clipboard_pictures(&self) -> bool {
        true
    }

    fn on_clipboard_picture(&self, picture: &[u8], sync: bool) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.clipboard_pictures.push((picture.to_vec(), sync));
        }
    }

    fn on_notice(&self, text: &str) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.notices.push(text.to_owned());
        }
    }

    fn on_capabilities(&self, features: &HostFeatures) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.features = Some(features.clone());
        }
    }

    fn on_resume(&self, progress: &ResumeProgress) {
        if let Ok(mut seen) = self.seen.lock() {
            seen.resume.push(*progress);
        }
    }

    fn on_closed(&self, reason: &CloseReason) {
        if let Ok(mut seen) = self.seen.lock() {
            // Exactly once: a second call is a bug the tests should see.
            assert!(
                seen.closed.is_none(),
                "on_closed was called twice, second reason {reason}"
            );
            seen.closed = Some(reason.clone());
        }
    }
}

/// A TCP relay the test can cut, to simulate a network drop.
///
/// `block` makes it accept and immediately drop new connections too, which is
/// what an outage looks like to a viewer that keeps retrying: the address is
/// reachable, nothing gets through. `cut` alone only kills the live
/// connections, so the next retry reconnects — a 250 ms blip.
pub(crate) struct Relay {
    pub(crate) port: u16,
    connections: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    blocked: Arc<AtomicBool>,
    /// When set, live connections stay open but nothing is forwarded: a
    /// blackhole, the shape of a Wi-Fi hop that leaves the socket alive.
    frozen: watch::Sender<bool>,
}

impl Relay {
    /// Forwards `port` to `target_port` on loopback.
    pub(crate) async fn start(target_port: u16) -> Self {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("relay bind");
        let port = listener.local_addr().expect("relay addr").port();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let handles = Arc::clone(&connections);
        let blocked = Arc::new(AtomicBool::new(false));
        let refuse = Arc::clone(&blocked);
        let (frozen, frozen_rx) = watch::channel(false);
        tokio::spawn(async move {
            loop {
                let Ok((mut client, _peer)) = listener.accept().await else {
                    break;
                };
                if refuse.load(Ordering::SeqCst) {
                    // An outage: the connection is accepted and destroyed.
                    drop(client);
                    continue;
                }
                let target = format!("127.0.0.1:{target_port}");
                let pause = frozen_rx.clone();
                let handle = tokio::spawn(async move {
                    let Ok(mut upstream) = tokio::net::TcpStream::connect(&target).await else {
                        return;
                    };
                    let (client_read, client_write) = client.split();
                    let (upstream_read, upstream_write) = upstream.split();
                    let (left, right) = tokio::join!(
                        pump(client_read, upstream_write, pause.clone()),
                        pump(upstream_read, client_write, pause),
                    );
                    tracing::debug!(?left, ?right, "relay connection ended");
                });
                handles
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(handle);
            }
        });
        Self {
            port,
            connections,
            blocked,
            frozen,
        }
    }

    /// Drops every forwarded connection: the viewer and the host both see a
    /// dead socket, while the relay keeps listening for the next one.
    pub(crate) fn cut(&self) {
        let mut connections = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for handle in connections.drain(..) {
            handle.abort();
        }
    }

    /// Cuts every connection and refuses new ones, so retries fail.
    pub(crate) fn cut_and_block(&self) {
        // Block first: a retry that races the cut must not slip through.
        self.block();
        self.cut();
    }

    /// Stops forwarding on every live connection without closing it, so the
    /// viewer sees silence (no `Stalled` socket error) rather than an end.
    pub(crate) fn freeze(&self) {
        self.frozen.send_replace(true);
    }

    /// Forwards again on the connections that survived.
    pub(crate) fn thaw(&self) {
        self.frozen.send_replace(false);
    }

    /// Refuses new connections.
    pub(crate) fn block(&self) {
        self.blocked.store(true, Ordering::SeqCst);
    }

    /// Lets connections through again.
    pub(crate) fn unblock(&self) {
        self.blocked.store(false, Ordering::SeqCst);
    }
}

/// Copies one direction, stopping while the relay is frozen.
///
/// A frozen pump does not read, so the sender's buffers fill and no packet
/// reaches the other side: the socket stays open and only the viewer's stall
/// watchdog can notice.
async fn pump<R, W>(
    mut read: R,
    mut write: W,
    mut frozen: watch::Receiver<bool>,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        if *frozen.borrow() {
            if frozen.changed().await.is_err() {
                return Ok(());
            }
            continue;
        }
        tokio::select! {
            biased;
            changed = frozen.changed() => {
                if changed.is_err() {
                    return Ok(());
                }
            }
            result = tokio::io::AsyncReadExt::read(&mut read, &mut buffer) => {
                let read = result?;
                if read == 0 {
                    return Ok(());
                }
                tokio::io::AsyncWriteExt::write_all(&mut write, &buffer[..read]).await?;
            }
        }
    }
}

/// A pinned-TLS relay that puts a lossy UDP leg under a session's input.
///
/// The viewer's control connection ends at this relay, which terminates TLS
/// with the host's own pairing identity and opens a second pinned session to
/// the real host. That lets it rewrite two fields end to end — the hello's UDP
/// port and the ack's host sender port — so both OYN2 directions pass through
/// one relay socket:
///
/// - **downlink** (host → viewer) is forwarded losslessly by default, so video
///   and input acknowledgements behave as they do on a healthy network;
/// - **uplink** (viewer → host), where plan 10's input datagrams travel, may
///   drop, reorder, or be frozen. `loss_downlink` does the same to the host's
///   datagrams, which also stops `InputAck` from arriving.
///
/// The TCP frames are pumped one OYN1 packet at a time (not as raw bytes), so
/// the relay sees the hello and the ack in the clear. Both TLS legs use the
/// same pairing key, which is exactly what a test wants: the viewer still
/// authenticates the host identity it paired with.
pub(crate) struct LossyInputRelay {
    /// The port the viewer connects to.
    pub(crate) port: u16,
    pub(crate) dropped_uplink: Arc<AtomicUsize>,
    pub(crate) dropped_downlink: Arc<AtomicUsize>,
    pub(crate) reordered: Arc<AtomicUsize>,
    pub(crate) forwarded_uplink: Arc<AtomicUsize>,
}

/// Shared state of one relay.
struct RelayState {
    viewer_udp: Mutex<Option<u16>>,
    host_udp: Mutex<Option<u16>>,
    relay_udp: u16,
    loss_uplink: u32,
    loss_downlink: u32,
    reorder_uplink: u32,
    rng: Mutex<u32>,
    dropped_uplink: Arc<AtomicUsize>,
    dropped_downlink: Arc<AtomicUsize>,
    reordered: Arc<AtomicUsize>,
    forwarded_uplink: Arc<AtomicUsize>,
}

impl RelayState {
    /// A small deterministic PRNG so a failing run can be repeated exactly.
    fn roll(&self, percent: u32) -> bool {
        if percent == 0 {
            return false;
        }
        let mut seed = self
            .rng
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (*seed >> 8) % 100 < percent
    }
}

impl LossyInputRelay {
    /// Starts a relay in front of `target_port`.
    ///
    /// `identity_path` is the host's `pairing.key`, so both TLS legs use the
    /// identity the viewer pinned.
    pub(crate) async fn start(
        target_port: u16,
        identity_path: PathBuf,
        loss_uplink: u32,
        reorder_uplink: u32,
        loss_downlink: u32,
    ) -> Self {
        let identity = HostIdentity::load_or_create(&identity_path).expect("relay identity");
        let acceptor = identity.acceptor().expect("relay acceptor");
        let key = identity.pairing_key().clone();
        let udp = tokio::net::UdpSocket::bind(("127.0.0.1", 0))
            .await
            .expect("relay udp bind");
        let relay_udp = udp.local_addr().expect("relay udp addr").port();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("relay tcp bind");
        let port = listener.local_addr().expect("relay tcp addr").port();
        let dropped_uplink = Arc::new(AtomicUsize::new(0));
        let dropped_downlink = Arc::new(AtomicUsize::new(0));
        let reordered = Arc::new(AtomicUsize::new(0));
        let forwarded_uplink = Arc::new(AtomicUsize::new(0));
        let state = Arc::new(RelayState {
            viewer_udp: Mutex::new(None),
            host_udp: Mutex::new(None),
            relay_udp,
            loss_uplink,
            loss_downlink,
            reorder_uplink,
            rng: Mutex::new(0x5eed_1234),
            dropped_uplink: Arc::clone(&dropped_uplink),
            dropped_downlink: Arc::clone(&dropped_downlink),
            reordered: Arc::clone(&reordered),
            forwarded_uplink: Arc::clone(&forwarded_uplink),
        });

        {
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                forward_udp(udp, state).await;
            });
        }

        let accept_state = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let Ok((client, _peer)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                let key = key.clone();
                let state = Arc::clone(&accept_state);
                tokio::spawn(async move {
                    let Ok(downstream) = accept_paired(&acceptor, client, &key).await else {
                        return;
                    };
                    let Ok(upstream_tcp) =
                        tokio::net::TcpStream::connect(("127.0.0.1", target_port)).await
                    else {
                        return;
                    };
                    let Ok(upstream) = open_paired(upstream_tcp, &key).await else {
                        return;
                    };
                    let (down_read, down_write) = tokio::io::split(downstream);
                    let (up_read, up_write) = tokio::io::split(upstream);
                    let _ = tokio::join!(
                        pump_frames(down_read, up_write, true, Arc::clone(&state)),
                        pump_frames(up_read, down_write, false, Arc::clone(&state)),
                    );
                });
            }
        });

        Self {
            port,
            dropped_uplink,
            dropped_downlink,
            reordered,
            forwarded_uplink,
        }
    }
}

/// Pumps OYN1 frames, rewriting the hello's UDP port and the ack's sender port.
async fn pump_frames<R, W>(
    mut read: R,
    mut write: W,
    to_host: bool,
    state: Arc<RelayState>,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut header = [0u8; HEADER_SIZE];
    loop {
        if read.read_exact(&mut header).await.is_err() {
            return Ok(());
        }
        let Ok(decoded) = decode_header(&header) else {
            return Ok(());
        };
        let Ok(length) = decoded.payload_len_usize() else {
            return Ok(());
        };
        let mut payload = vec![0u8; length];
        if read.read_exact(&mut payload).await.is_err() {
            return Ok(());
        }
        if to_host && decoded.raw_type == TYPE_HELLO {
            if let Ok(hello) = Hello::decode(&payload)
                && let Some(port) = hello.udp_port
            {
                *state
                    .viewer_udp
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(port);
                if let Some(bytes) = payload.get_mut(15..17) {
                    bytes.copy_from_slice(&state.relay_udp.to_be_bytes());
                }
            }
        } else if !to_host && decoded.raw_type == TYPE_ACK {
            // transport byte 20 == 1 means OYN2 over UDP; the sender port is
            // bytes 22..24 (HelloAck::decode reads it from there).
            if payload.len() >= 24 && payload[20] == 1 {
                let host = u16::from_be_bytes([payload[22], payload[23]]);
                if host != 0 {
                    *state
                        .host_udp
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
                    payload[22..24].copy_from_slice(&state.relay_udp.to_be_bytes());
                }
            }
        }
        if write.write_all(&header).await.is_err() || write.write_all(&payload).await.is_err() {
            return Ok(());
        }
    }
}

/// Forwards the relay socket in both directions, with loss and reordering on
/// the viewer→host leg.
async fn forward_udp(socket: tokio::net::UdpSocket, state: Arc<RelayState>) {
    let mut buffer = vec![0u8; 2_048];
    let mut delayed: Option<(Vec<u8>, SocketAddr)> = None;
    loop {
        let Ok((length, source)) = socket.recv_from(&mut buffer).await else {
            return;
        };
        let data = buffer.get(..length).unwrap_or_default().to_vec();
        let viewer = *state
            .viewer_udp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let host = {
            let mut host = state
                .host_udp
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if host.is_none() && Some(source.port()) != viewer {
                *host = Some(source.port());
            }
            *host
        };
        let Some(host) = host else {
            continue;
        };
        let target = SocketAddr::from(([127, 0, 0, 1], host));
        if Some(source.port()) == viewer {
            // Uplink: the leg input travels on.
            if state.roll(state.loss_uplink) {
                state.dropped_uplink.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if state.roll(state.reorder_uplink) {
                state.reordered.fetch_add(1, Ordering::Relaxed);
                if let Some((older, older_target)) = delayed.take() {
                    let _ = socket.send_to(&older, older_target).await;
                }
                delayed = Some((data, target));
                continue;
            }
            if let Some((older, older_target)) = delayed.take() {
                let _ = socket.send_to(&older, older_target).await;
            }
            if socket.send_to(&data, target).await.is_ok() {
                state.forwarded_uplink.fetch_add(1, Ordering::Relaxed);
            }
        } else if source.port() == host {
            // Downlink: video, audio and the input acknowledgements.
            if state.roll(state.loss_downlink) {
                state.dropped_downlink.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            if let Some(viewer) = viewer {
                let _ = socket
                    .send_to(&data, SocketAddr::from(([127, 0, 0, 1], viewer)))
                    .await;
            }
        }
    }
}
