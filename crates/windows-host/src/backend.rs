//! Windows implementations of the engine's backend traits.
//!
//! Each type here is a thin adapter: WGC/DXGI capture and NVENC stay in
//! [`crate::capture`], WASAPI and Opus in [`crate::audio`] and
//! [`crate::opus`], clipboard in [`crate::clipboard`], consent dialogs in
//! [`crate::consent`]. The engine owns every protocol decision; this module
//! only makes the Windows calls.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use oyna_bonjour_discovery::{Advertisement, HostAdvertiser};
use oyna_host_engine::{
    AdvertiseInfo, Advertiser, AudioConfig, AudioHandle, AudioSource, CaptureConfig, CaptureHandle,
    CaptureTarget, Clipboard, DisplayInfo, DisplaySource, FrameSink, HostClock, HostPrompter,
    InputSink, InputSource, OneOffDecision, PromptFuture, ViewerDecision,
};
use oyna_input_injector::{GuestPermission, InputInjector};
use oyna_transport::codec::CodecSet;
use windows_capture::monitor::Monitor;

use crate::audio::AudioCapture;
use crate::capture::{
    CaptureFlags, WindowsCapture, WindowsCaptureControl, host_monotonic_us, probe_hardware_encoders,
};

/// The person at this PC allowed the input; the engine gates admission, so the
/// injector itself sees a fully permitted guest.
const ALLOWED: GuestPermission = GuestPermission {
    allow_mouse: true,
    allow_keyboard: true,
    allow_clipboard: true,
};

/// QPC-based host clock, shared with the WGC worker process.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsClock;

impl HostClock for WindowsClock {
    fn now_us(&self) -> u64 {
        host_monotonic_us()
    }
}

static HOST_CODECS: OnceLock<CodecSet> = OnceLock::new();

/// Displays and NVENC on this machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsDisplay;

impl WindowsDisplay {
    /// Prepare codec capabilities once per host process. This
    /// touches no display surfaces and leaves no encoder session running.
    pub(crate) fn prepare() {
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| {
            if let Err(error) = std::thread::Builder::new()
                .name("oyna-video-prepare".into())
                .spawn(|| {
                    let _ = WindowsDisplay.codecs();
                })
            {
                tracing::debug!(%error, "video preparation deferred to first use");
            }
        });
    }
}

impl DisplaySource for WindowsDisplay {
    fn codecs(&self) -> CodecSet {
        *HOST_CODECS.get_or_init(probe_hardware_encoders)
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        let monitor = monitor(index)?;
        let width = monitor
            .width()
            .map_err(|error| format!("monitor width: {error:?}"))?;
        let height = monitor
            .height()
            .map_err(|error| format!("monitor height: {error:?}"))?;
        Ok(DisplayInfo {
            index,
            width,
            height,
        })
    }

    fn output_refresh_hz(&self, index: usize) -> Option<u16> {
        // The monitor's current mode, not its maximum: a 240 Hz panel running
        // at 60 Hz scans out at 60, and that is the rate the stream can match.
        let monitor = monitor(index).ok()?;
        let hz = monitor.refresh_rate().ok()?;
        u16::try_from(hz).ok().filter(|hz| *hz > 0)
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        let monitor = monitor(config.display_index)?;
        // The sharing banner's Pause drops frames here (crate::pause).
        let sink = crate::pause::pausing_sink(sink, &config.force_keyframe);
        let flags = Arc::new(CaptureFlags {
            stop: config.stop,
            force_keyframe: config.force_keyframe,
            wgc_closed: Arc::new(AtomicBool::new(false)),
            epoch_us: config.epoch_us,
            sink,
            fps: config.fps,
            bitrate_bps: config.bitrate_bps,
            desired_width: AtomicU32::new(config.width),
            desired_height: AtomicU32::new(config.height),
            desired_bitrate_bps: AtomicU32::new(config.bitrate_bps),
            desired_fps: AtomicU32::new(config.fps),
            codec: config.codec,
            encode_quality: config.encode_quality,
        });
        let control = WindowsCapture::start(monitor, Arc::clone(&flags))?;
        Ok(Box::new(WindowsCaptureHandle {
            flags,
            control: Some(control),
        }))
    }
}

/// Resolves the monitor index the viewer selected. `0` is the primary display.
fn monitor(index: usize) -> Result<Monitor, String> {
    let resolved = if index == 0 {
        Monitor::primary()
    } else {
        Monitor::from_index(index)
    };
    resolved.map_err(|error| format!("monitor {index}: {error:?}"))
}

/// One running capture thread plus the flags it reads.
struct WindowsCaptureHandle {
    flags: Arc<CaptureFlags>,
    control: Option<WindowsCaptureControl>,
}

impl CaptureHandle for WindowsCaptureHandle {
    fn reconfigure(&mut self, target: CaptureTarget) {
        // The capture thread rebuilds the NVENC session when these differ from
        // the running encoder, and that restart sends the IDR.
        self.flags
            .desired_width
            .store(target.width, Ordering::Relaxed);
        self.flags
            .desired_height
            .store(target.height, Ordering::Relaxed);
        self.flags
            .desired_bitrate_bps
            .store(target.bitrate_bps, Ordering::Relaxed);
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        self.flags
            .desired_bitrate_bps
            .store(bitrate_bps, Ordering::Relaxed);
    }

    fn set_fps(&mut self, fps: u32) {
        self.flags.desired_fps.store(fps, Ordering::Relaxed);
    }

    fn request_keyframe(&mut self) {
        self.flags.force_keyframe.store(true, Ordering::Relaxed);
    }

    fn stop(&mut self) {
        self.flags.stop.store(true, Ordering::Relaxed);
        if let Some(control) = self.control.take() {
            control.stop();
        }
    }
}

/// Pointer and keyboard injection through `SendInput`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsInput;

impl InputSource for WindowsInput {
    fn open(&self, width: u32, height: u32) -> Box<dyn InputSink> {
        Box::new(WindowsInputSink(InputInjector::new(0, 0, width, height)))
    }
}

struct WindowsInputSink(InputInjector);

impl InputSink for WindowsInputSink {
    fn pointer(&mut self, buttons: u8, x: u16, y: u16) {
        self.0.inject_pointer(buttons, x, y, &ALLOWED);
    }

    fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, scroll_x: i16, scroll_y: i16) {
        self.0
            .inject_relative_pointer(buttons, dx, dy, scroll_x, scroll_y, &ALLOWED);
    }

    fn scroll(&mut self, scroll_x: i16, scroll_y: i16) {
        self.0.inject_scroll(scroll_x, scroll_y, &ALLOWED);
    }

    fn key(&mut self, down: bool, keysym: u32) {
        self.0.inject_key(down, keysym, &ALLOWED);
    }

    fn touch(&mut self, event: &oyna_protocol::TouchEvent) {
        self.0.inject_touch(
            event.touch_id,
            event.x,
            event.y,
            event.action,
            event.pressure,
            event.major_axis,
            event.minor_axis,
            &ALLOWED,
        );
    }

    fn pen(&mut self, event: &oyna_protocol::PenEvent) {
        self.0.inject_pen(
            event.x,
            event.y,
            event.pressure,
            event.tilt_x,
            event.tilt_y,
            event.buttons,
            event.action,
            &ALLOWED,
        );
    }

    fn release_all(&mut self) {
        self.0.release_all();
    }
}

/// The native Windows clipboard, text and pictures.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsClipboard;

impl Clipboard for WindowsClipboard {
    fn read_text(&self) -> Option<String> {
        crate::clipboard::read_text()
    }

    fn write_text(&self, text: &str) -> bool {
        crate::clipboard::write_text(text)
    }

    fn change_count(&self) -> Option<u64> {
        Some(crate::clipboard::sequence_number())
    }

    fn carries_pictures(&self) -> bool {
        true
    }

    fn read_picture(&self) -> Option<Vec<u8>> {
        crate::clipboard_picture::read()
    }

    fn write_picture(&self, picture: &[u8]) -> bool {
        crate::clipboard_picture::write(picture)
    }
}

/// WASAPI loopback capture with PCM and Opus output.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsAudio;

impl AudioSource for WindowsAudio {
    fn opus_available(&self) -> bool {
        crate::opus::available()
    }

    fn start(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String> {
        let capture = AudioCapture::start(
            config.output,
            config.mode,
            config.game,
            config.stop,
            config.epoch_us,
            config.bitrate_bps,
            config.redundancy,
        )?;
        Ok(Box::new(capture))
    }
}

impl AudioHandle for AudioCapture {
    fn stop(self: Box<Self>) {
        AudioCapture::stop(*self);
    }
}

/// mDNS advertising through `oyna-bonjour-discovery`.
#[derive(Debug, Default)]
pub struct WindowsAdvertiser {
    registered: Mutex<Option<HostAdvertiser>>,
}

impl WindowsAdvertiser {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl Advertiser for WindowsAdvertiser {
    fn register(&self, info: &AdvertiseInfo<'_>) -> Result<(), String> {
        // Plan 14 A: the advertisement is neutral and says nothing about the
        // owner. The engine supplies today's rid when this host has an
        // identity, so the owner's devices can resolve it; a stranger only sees
        // the rotating code.
        let device_name = info.instance_name.trim();
        let advertiser = HostAdvertiser::register(&Advertisement {
            port: info.port,
            name: (!device_name.is_empty()).then_some(device_name),
            platform_word: "Windows",
            rid: info.rid.as_ref(),
            role: "host",
            state: "ready",
            // On when the Windows app takes Drops (task 29, step 6).
            drop: None,
        })?;
        if let Ok(mut registered) = self.registered.lock() {
            *registered = Some(advertiser);
        }
        Ok(())
    }

    fn unregister(&self) {
        if let Ok(mut registered) = self.registered.lock() {
            registered.take();
        }
    }
}

/// Consent and one-off prompts as native message boxes.
///
/// The message box blocks its thread, so each prompt runs on the blocking pool
/// and the session keeps servicing the runtime meanwhile.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsPrompter;

impl HostPrompter for WindowsPrompter {
    fn confirm_viewer(&self, peer: SocketAddr) -> PromptFuture<'_, ViewerDecision> {
        Box::pin(async move {
            match ask(peer).await {
                crate::consent::Decision::Deny => ViewerDecision::Deny,
                crate::consent::Decision::ViewOnly => ViewerDecision::ViewOnly,
                crate::consent::Decision::Control => ViewerDecision::Control,
            }
        })
    }

    fn ask_one_off(&self, peer: SocketAddr) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async move {
            match ask(peer).await {
                crate::consent::Decision::Deny => OneOffDecision::Deny,
                crate::consent::Decision::ViewOnly => OneOffDecision::ViewOnly,
                crate::consent::Decision::Control => OneOffDecision::Control,
            }
        })
    }

    fn confirm_files(
        &self,
        peer: SocketAddr,
        files: &[oyna_host_engine::FilePrompt],
    ) -> PromptFuture<'_, bool> {
        let files = files.to_vec();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || crate::consent::ask_files(peer, &files))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "file prompt task failed; refusing the transfer");
                    false
                })
        })
    }

    fn ask_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
        _controller_only: bool,
    ) -> PromptFuture<'_, OneOffDecision> {
        Box::pin(async move {
            match ask_named(peer, name).await {
                crate::consent::Decision::Deny => OneOffDecision::Deny,
                crate::consent::Decision::ViewOnly => OneOffDecision::ViewOnly,
                crate::consent::Decision::Control => OneOffDecision::Control,
            }
        })
    }

    fn ask_remember_visitor(
        &self,
        peer: SocketAddr,
        name: Option<String>,
    ) -> PromptFuture<'_, bool> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                crate::consent::ask_remember_named(peer, name.as_deref())
            })
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "remember prompt task failed; not remembering");
                false
            })
        })
    }

    fn ask_remember(&self, peer: SocketAddr) -> PromptFuture<'_, bool> {
        Box::pin(async move {
            tokio::task::spawn_blocking(move || crate::consent::ask_remember(peer))
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "remember prompt task failed; not remembering");
                    false
                })
        })
    }
}

async fn ask(peer: SocketAddr) -> crate::consent::Decision {
    ask_named(peer, None).await
}

async fn ask_named(peer: SocketAddr, name: Option<String>) -> crate::consent::Decision {
    tokio::task::spawn_blocking(move || crate::consent::ask_named(peer, name.as_deref()))
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "consent prompt task failed; refusing viewer");
            crate::consent::Decision::Deny
        })
}
