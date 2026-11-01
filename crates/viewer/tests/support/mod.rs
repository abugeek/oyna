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
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_host_engine::{
    AudioConfig, AudioHandle, AudioSource, Backends, CaptureConfig, CaptureHandle, CaptureTarget,
    Clipboard, DisplayInfo, DisplaySource, EncodedFrame, EngineConfig, FileSinkSource, FrameSink,
    HostClock, HostPrompter, InputSink, InputSource, NoopObserver, OneOffDecision, PromptFuture,
    ViewerDecision, WakeSource, run_with_shutdown,
};
use oyna_protocol::{AudioEncoding, AudioMode, audio_packet, opus_audio_packet};
use oyna_transport::codec::{Codec, CodecSet};
use oyna_viewer::{
    AccessUnit, AudioPacket, CloseReason, HostFeatures, ResumeProgress, SessionSink, StreamInfo,
};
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
        self.events
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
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

    fn release_all(&mut self) {
        self.record("release_all".to_owned());
    }
}

#[derive(Debug, Default)]
struct FakeClipboard {
    text: Mutex<String>,
}

impl FakeClipboard {
    fn new(text: &str) -> Self {
        Self {
            text: Mutex::new(text.to_owned()),
        }
    }

    /// What the host clipboard holds now.
    fn text(&self) -> String {
        self.text
            .lock()
            .map(|text| text.clone())
            .unwrap_or_default()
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
}

/// A running host on loopback.
pub(crate) struct Host {
    pub(crate) port: u16,
    pub(crate) state: Arc<FakeState>,
    pub(crate) recorder: Arc<Recorder>,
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

fn config(port: u16, options: &HostOptions) -> EngineConfig {
    EngineConfig {
        bind: "127.0.0.1".to_owned(),
        port,
        fps: 60,
        bitrate_kbps: 8_000,
        monitor: 0,
        // Two slots: the readiness probe's connection may still be releasing
        // its slot when the real viewer connects.
        max_viewers: 2,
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

fn backends(
    options: &HostOptions,
    state: Arc<FakeState>,
    recorder: Arc<Recorder>,
    clipboard: Arc<FakeClipboard>,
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
        audio: options
            .audio
            .then(|| Arc::new(FakeAudio) as Arc<dyn AudioSource>),
        clipboard,
        files: options
            .files_dir
            .as_ref()
            .map(|directory| Arc::new(RealFileSinks(directory.clone())) as Arc<dyn FileSinkSource>),
        advertiser: None,
        clock,
        prompter: Arc::new(FakePrompter),
        observer: Arc::new(NoopObserver),
        // The engine tests do not need assertions; the window between a
        // session starting and stopping is microseconds of test time.
        power: None,
        // The platform can enumerate interfaces. Only a trusted device session
        // may see them, which is what the device-TLS test asserts.
        wake: Some(Arc::new(FakeWake)),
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
    let backends = backends(
        &options,
        Arc::clone(&state),
        Arc::clone(&recorder),
        Arc::clone(&clipboard),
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
    Host {
        port,
        state,
        recorder,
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
    pub(crate) notices: Vec<String>,
    /// Resume progress, in the order the resumer reported it.
    pub(crate) resume: Vec<ResumeProgress>,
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
