//! Shares an iPhone's or iPad's screen: the host engine inside the app.
//!
//! iOS hands the app pictures of the whole screen while the person shares it.
//! Swift encodes them with VideoToolbox; everything else (who may watch, the
//! session, the network) is the same engine the Mac runs. Two things are
//! different here:
//!
//! - **Watching only.** iOS lets no app control another one, so every session
//!   is view-only, and there is no clipboard, no files and no Drop.
//! - **Nobody to ask.** Another app is usually in front. It serves devices
//!   this phone already trusts and refuses everyone else; a Saved device set
//!   to "Ask me each time" gets in only when the person chose it here.
//!
//! Swift asks [`PhoneHost::wanted`] for each picture instead of being told, so
//! no call from here ever reaches the capture queue.

// UniFFI's generated scaffolding is FFI and uses unsafe; the hand-written code
// below does not.
#![allow(unsafe_code)]
// UniFFI methods take their arguments by value.
#![allow(clippy::needless_pass_by_value)]

use std::collections::BTreeMap;
use std::fs::File;
use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use oyna_core::{KeyStore, KeyStoreError, Platform};
use oyna_device::{DeviceRuntime, HostAcceptor, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_host_engine::{
    AdvertiseInfo, Advertiser, Backends, CaptureConfig, CaptureHandle, CaptureTarget, Clipboard,
    DisplayInfo, DisplaySource, EncodedFrame, EngineConfig, FrameSink, HostClock, HostObserver,
    HostPrompter, InputSink, InputSource, OneOffDecision, PromptFuture, ViewerDecision,
    ViewerLabel,
};
use oyna_transport::codec::{Codec, CodecSet};
use tokio::sync::watch;

uniffi::setup_scaffolding!();

/// Everyone watching at once. Each one has an encoder of its own.
const MAX_VIEWERS: usize = 3;
const MAX_FPS: u32 = 60;
const MAX_BITRATE_KBPS: u32 = 20_000;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why the screen could not be shared.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum PhoneHostError {
    #[error("device identity: {0}")]
    Identity(String),
    #[error("engine: {0}")]
    Engine(String),
}

/// What only the iPhone can do. Called on background threads.
#[uniffi::export(with_foreign)]
pub trait PhonePlatform: Send + Sync {
    /// Encrypts with the app's wrapping key; `None` when it can't be read.
    fn seal(&self, plaintext: Vec<u8>) -> Option<Vec<u8>>;
    fn unseal(&self, sealed: Vec<u8>) -> Option<Vec<u8>>;
    /// Publishes `_oyna._tcp` until sharing ends. `txt` is the finished record.
    fn advertise(&self, name: String, port: u16, txt: Vec<u8>);
    /// Whether the person just chose to show this device the screen.
    fn is_invited(&self, public_key: Vec<u8>) -> bool;
    /// The names of everyone watching now.
    fn watched_by(&self, names: Vec<String>);
    /// A newly opened stream needs its first picture even on a still screen.
    fn stream_ready(&self);
}

/// What one viewer needs from the encoder now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct WantedStream {
    pub id: u64,
    /// Encode the newest picture for this one now.
    pub encode: bool,
    pub keyframe: bool,
    pub hevc: bool,
    /// For the way the screen was when the viewer came; turn it with the phone.
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub fps: u32,
}

/// One viewer's picture stream, between the engine and the encoder in Swift.
struct Stream {
    sink: Arc<dyn FrameSink>,
    hevc: bool,
    shape: Mutex<Shape>,
    force_keyframe: Arc<AtomicBool>,
    motion_frames: Arc<AtomicU64>,
    /// Time of the first picture, which is 0 for the viewer.
    first_us: Mutex<Option<u64>>,
}

#[derive(Clone, Copy)]
struct Shape {
    target: CaptureTarget,
    fps: u32,
    /// When the last picture was encoded.
    sent_us: Option<u64>,
    /// The newest picture has not been sent to this viewer.
    behind: bool,
}

type Streams = Arc<Mutex<BTreeMap<u64, Arc<Stream>>>>;

/// The phone's one screen.
struct PhoneScreen {
    platform: Arc<dyn PhonePlatform>,
    width: u32,
    height: u32,
    streams: Streams,
    next_id: AtomicU64,
}

impl DisplaySource for PhoneScreen {
    fn codecs(&self) -> CodecSet {
        CodecSet::EMPTY.with(Codec::H264).with(Codec::Hevc)
    }

    fn display_name(&self) -> &'static str {
        "Screen"
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        Ok(DisplayInfo {
            index,
            width: self.width,
            height: self.height,
        })
    }

    fn output_refresh_hz(&self, _index: usize) -> Option<u16> {
        u16::try_from(MAX_FPS).ok()
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        let stream = Arc::new(Stream {
            sink,
            hevc: config.codec == Codec::Hevc.wire_id(),
            shape: Mutex::new(Shape {
                target: config.target(),
                fps: config.fps,
                sent_us: None,
                behind: true,
            }),
            force_keyframe: config.force_keyframe,
            motion_frames: config.motion_frames,
            first_us: Mutex::new(None),
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.streams).insert(id, Arc::clone(&stream));
        Ok(Box::new(PhoneCapture {
            first_picture: Some(Arc::clone(&self.platform)),
            id,
            stream,
            streams: Arc::clone(&self.streams),
        }))
    }
}

struct PhoneCapture {
    first_picture: Option<Arc<dyn PhonePlatform>>,
    id: u64,
    stream: Arc<Stream>,
    streams: Streams,
}

impl CaptureHandle for PhoneCapture {
    fn reconfigure(&mut self, target: CaptureTarget) {
        let mut shape = lock(&self.stream.shape);
        shape.target = target;
        // On a still screen the new size would wait for the next change.
        shape.behind = true;
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        lock(&self.stream.shape).target.bitrate_bps = bitrate_bps;
        self.request_keyframe();
    }

    fn set_fps(&mut self, fps: u32) {
        lock(&self.stream.shape).fps = fps;
    }

    fn request_keyframe(&mut self) {
        self.stream.force_keyframe.store(true, Ordering::Relaxed);
        // The engine requests an IDR immediately after open. The stream is
        // registered and both locks are free before Swift can call wanted().
        if let Some(platform) = self.first_picture.take() {
            platform.stream_ready();
        }
    }

    fn motion_frames(&self) -> u64 {
        self.stream.motion_frames.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        lock(&self.streams).remove(&self.id);
    }
}

impl Drop for PhoneCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Watching only: nothing a viewer sends can touch the phone.
struct NoInput;

impl InputSource for NoInput {
    fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
        Box::new(Self)
    }
}

impl InputSink for NoInput {
    fn pointer(&mut self, _buttons: u8, _x: u16, _y: u16) {}
    fn relative_pointer(&mut self, _b: u8, _dx: i16, _dy: i16, _sx: i16, _sy: i16) {}
    fn scroll(&mut self, _scroll_x: i16, _scroll_y: i16) {}
    fn key(&mut self, _down: bool, _keysym: u32) {}
    fn release_all(&mut self) {}
}

struct NoClipboard;

impl Clipboard for NoClipboard {
    fn read_text(&self) -> Option<String> {
        None
    }

    fn write_text(&self, _text: &str) -> bool {
        false
    }
}

/// The clock iOS stamps pictures with. `Instant` runs on the same one,
/// but only Swift can read its absolute value.
struct PhoneClock {
    started_us: u64,
    started: Instant,
}

impl HostClock for PhoneClock {
    fn now_us(&self) -> u64 {
        let elapsed = u64::try_from(self.started.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.started_us.saturating_add(elapsed)
    }
}

/// Tells Swift what to publish, and that the engine listens by then.
struct Publisher {
    platform: Arc<dyn PhonePlatform>,
    listening: mpsc::Sender<Result<(), String>>,
}

impl Advertiser for Publisher {
    fn register(&self, info: &AdvertiseInfo<'_>) -> Result<(), String> {
        self.platform
            .advertise(info.instance_name.to_owned(), info.port, info.txt_record());
        self.listening
            .send(Ok(()))
            .map_err(|_| "nobody waits for the engine".to_owned())
    }

    fn unregister(&self) {}
}

struct Prompter(Arc<dyn PhonePlatform>);

impl HostPrompter for Prompter {
    fn confirm_viewer(&self, _peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async { ViewerDecision::Deny })
    }

    fn confirm_known(
        &self,
        _peer: SocketAddr,
        public_key: [u8; 32],
    ) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async move {
            if self.0.is_invited(public_key.to_vec()) {
                ViewerDecision::ViewOnly
            } else {
                ViewerDecision::Deny
            }
        })
    }

    fn ask_one_off(&self, _peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async { OneOffDecision::Deny })
    }

    fn ask_remember(&self, _peer: SocketAddr) -> PromptFuture<'_, bool> {
        Box::pin(async { false })
    }
}

impl PairingPrompt for Prompter {
    fn confirm<'a>(
        &'a self,
        _request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async { PairingAnswer::Reject })
    }
}

struct Watchers {
    platform: Arc<dyn PhonePlatform>,
    names: Mutex<BTreeMap<SocketAddr, String>>,
}

impl Watchers {
    fn tell(&self, change: impl FnOnce(&mut BTreeMap<SocketAddr, String>)) {
        let names = {
            let mut names = lock(&self.names);
            change(&mut names);
            names.values().cloned().collect()
        };
        self.platform.watched_by(names);
    }
}

impl HostObserver for Watchers {
    fn session_identified(&self, peer: SocketAddr, viewer: &ViewerLabel) {
        let name = viewer.name.clone().unwrap_or_default();
        self.tell(|names| {
            names.insert(peer, name);
        });
    }

    fn session_ended(&self, peer: SocketAddr) {
        self.tell(|names| {
            names.remove(&peer);
        });
    }
}

struct PhoneKeys(Arc<dyn PhonePlatform>);

impl std::fmt::Debug for PhoneKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhoneKeys")
    }
}

impl KeyStore for PhoneKeys {
    fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        self.0
            .seal(plaintext.to_vec())
            .ok_or_else(|| KeyStoreError::Unavailable("the app's key".to_owned()))
    }

    fn unseal(&self, sealed: &[u8]) -> Result<Vec<u8>, KeyStoreError> {
        self.0
            .unseal(sealed.to_vec())
            .ok_or(KeyStoreError::Rejected)
    }

    /// Not `Denied`: nobody said no, there is only no window to ask in.
    fn authenticate(&self, _reason: &str) -> Result<(), KeyStoreError> {
        Err(KeyStoreError::Unavailable("no window to ask in".to_owned()))
    }
}

/// Shares the screen from [`PhoneHost::start`] until [`PhoneHost::stop`].
#[derive(uniffi::Object)]
pub struct PhoneHost {
    streams: Streams,
    clock: Arc<PhoneClock>,
    shutdown: watch::Sender<bool>,
    engine: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl std::fmt::Debug for PhoneHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhoneHost").finish_non_exhaustive()
    }
}

#[uniffi::export]
impl PhoneHost {
    /// Opens the app's identity in `data_dir` and listens on `port`.
    ///
    /// `width` and `height` are the first picture's, the way the phone is held;
    /// `now_us` is the clock its time stamps use. The log of this run replaces
    /// the last one's at `log_file`.
    #[uniffi::constructor]
    pub fn start(
        platform: Arc<dyn PhonePlatform>,
        data_dir: String,
        log_file: String,
        port: u16,
        width: u32,
        height: u32,
        now_us: u64,
    ) -> Result<Arc<Self>, PhoneHostError> {
        write_log_to(&log_file);
        let runtime = DeviceRuntime::open(
            Path::new(&data_dir),
            Arc::new(PhoneKeys(Arc::clone(&platform))),
            "iPhone",
            Platform::Ios,
        )
        .map_err(|error| PhoneHostError::Identity(error.to_string()))?;
        let runtime = Arc::new(runtime);
        let prompter = Arc::new(Prompter(Arc::clone(&platform)));

        let config = EngineConfig {
            bind: "0.0.0.0".to_owned(),
            port,
            fps: MAX_FPS,
            bitrate_kbps: MAX_BITRATE_KBPS,
            monitor: 0,
            max_viewers: MAX_VIEWERS,
            require_consent: true,
            view_only: true,
            headless: false,
            opus: false,
            audio_bitrate_kbps: 0,
            audio_redundancy: 0,
            encode_quality: false,
            log_input: false,
            pairing_key_file: None,
            instance_name: runtime.device_name(),
            device: Some(Arc::new(HostAcceptor::new(
                runtime,
                None,
                Arc::clone(&prompter) as Arc<dyn PairingPrompt>,
            ))),
            approvals: None,
            platform: "ios".to_owned(),
        };
        let streams = Streams::default();
        let clock = Arc::new(PhoneClock {
            started_us: now_us,
            started: Instant::now(),
        });
        let (listening, started) = mpsc::channel();
        let backends = Backends {
            display: Arc::new(PhoneScreen {
                platform: Arc::clone(&platform),
                width,
                height,
                streams: Arc::clone(&streams),
                next_id: AtomicU64::new(1),
            }),
            input: Arc::new(NoInput),
            gamepads: oyna_host_engine::no_gamepads(),
            audio: None,
            audio_mute: None,
            clipboard: Arc::new(NoClipboard),
            files: None,
            advertiser: Some(Arc::new(Publisher {
                platform: Arc::clone(&platform),
                listening: listening.clone(),
            })),
            clock: Arc::clone(&clock) as Arc<dyn HostClock>,
            prompter,
            observer: Arc::new(Watchers {
                platform,
                names: Mutex::default(),
            }),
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
        let engine = std::thread::Builder::new()
            .name("oyna.phone.engine".to_owned())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .map_err(|error| format!("tokio runtime: {error}"))
                    .and_then(|runtime| {
                        runtime.block_on(oyna_host_engine::run_with_shutdown(
                            config,
                            backends,
                            shutdown_rx,
                        ))
                    });
                if let Err(message) = result {
                    tracing::error!(%message, "engine stopped");
                    // Heard only by a start that still waits.
                    listening.send(Err(message)).ok();
                }
            })
            .map_err(|error| PhoneHostError::Engine(error.to_string()))?;
        let host = Arc::new(Self {
            streams,
            clock,
            shutdown,
            engine: Mutex::new(Some(engine)),
        });
        match started.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(host),
            Ok(Err(message)) => Err(PhoneHostError::Engine(message)),
            Err(error) => Err(PhoneHostError::Engine(error.to_string())),
        }
    }

    /// What every viewer needs at `now_us`. `changed` says a new picture came;
    /// ask without one too, a few times a second: someone who starts watching a
    /// still screen needs it as well. An encoder whose id is gone can go.
    #[must_use]
    pub fn wanted(&self, now_us: u64, changed: bool) -> Vec<WantedStream> {
        lock(&self.streams)
            .iter()
            .map(|(id, stream)| {
                let mut shape = lock(&stream.shape);
                shape.behind |= changed;
                let keyframe = stream.force_keyframe.swap(false, Ordering::Relaxed);
                // A little early is on time: pictures don't come evenly.
                let gap = 750_000 / u64::from(shape.fps.max(1));
                let due = shape
                    .sent_us
                    .is_none_or(|sent| now_us.saturating_sub(sent) >= gap);
                let encode = keyframe || (shape.behind && due);
                if encode {
                    if shape.behind {
                        stream.motion_frames.fetch_add(1, Ordering::Relaxed);
                    }
                    shape.sent_us = Some(now_us);
                    shape.behind = false;
                }
                WantedStream {
                    id: *id,
                    encode,
                    keyframe,
                    hevc: stream.hevc,
                    width: shape.target.width,
                    height: shape.target.height,
                    bitrate_bps: shape.target.bitrate_bps,
                    fps: shape.fps,
                }
            })
            .collect()
    }

    /// Hands over one encoded picture as Annex-B, taken at `taken_us`.
    pub fn encoded(&self, id: u64, data: Vec<u8>, keyframe: bool, taken_us: u64) {
        // Out of the lock first: sending takes a moment.
        let Some(stream) = lock(&self.streams).get(&id).cloned() else {
            return;
        };
        let first_us = *lock(&stream.first_us).get_or_insert(taken_us);
        stream.sink.on_encoded(EncodedFrame {
            data: &data,
            keyframe,
            pts_us: taken_us.saturating_sub(first_us),
            capture_host_us: taken_us,
            send_host_us: self.clock.now_us(),
        });
    }

    /// The encoder failed or dropped a picture: the next one starts afresh.
    pub fn lost(&self, id: u64) {
        if let Some(stream) = lock(&self.streams).get(&id) {
            stream.force_keyframe.store(true, Ordering::Relaxed);
        }
    }

    /// Ends every session and stops listening.
    pub fn stop(&self) {
        self.shutdown.send(true).ok();
        if let Some(engine) = lock(&self.engine).take()
            && engine.join().is_err()
        {
            tracing::error!("the engine's thread crashed");
        }
    }
}

impl Drop for PhoneHost {
    fn drop(&mut self) {
        self.stop();
    }
}

/// One small file per run, to find out what happened on somebody's phone.
fn write_log_to(path: &str) {
    match File::create(path) {
        Ok(file) => {
            // Refused when this process already writes one, which is fine.
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(Mutex::new(file))
                .with_max_level(tracing::Level::INFO)
                .try_init()
                .ok();
        }
        Err(error) => tracing::warn!(%error, "no log file"),
    }
}
