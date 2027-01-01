//! The viewer half of the same control surface the menu-bar host uses.
//!
//! One app per platform: this module lets the macOS app watch and control
//! another computer without a second download. It wraps `oyna-viewer` (the
//! session, OYN2 media, audio, clipboard, resume) and `oyna-device` (this
//! Mac's identity, trust store and the pairing comparison), and reuses the
//! exact identity directory the host uses through [`crate::shared_runtime`].
//!
//! Nothing media-shaped is decoded here: [`ViewerEvents::on_video`] and
//! `on_audio` hand encoded access units and Opus packets to Swift, which owns
//! VideoToolbox and AVAudioEngine. That is the same split `oyna-win-ffi` uses
//! for WinUI, so a decoder bug is never a protocol bug.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use oyna_bonjour_discovery::OynaHost;
use oyna_device::{DeviceRuntime, PairingAnswer, PairingPrompt, PairingRequest};
use oyna_host_engine::Clipboard;
use oyna_host_macos::clipboard::MacClipboard;
use oyna_host_macos::keystore::{self, KeySource, KeyStoreChoice};
use oyna_transport::codec::{Codec, CodecSet};
use oyna_viewer::{
    AccessUnit, AudioPacket, CloseReason, CodecRequest, ConnectRequest, FileTransfer,
    FileTransferListener, MediaTransport, PictureDesk, PointerAction, PointerEvent, ResumeProgress,
    SessionHandle, SessionSink, SharedPictures, StreamInfo, TransferOutcome, TransferState,
    ViewerError, ViewerRuntime,
};
use tokio::net::TcpStream;
use tokio::sync::oneshot;

/// The process-wide Tokio runtime the viewer and pairing run on.
///
/// The host starts its engine on its own thread with its own runtime; the
/// viewer keeps this one alive for the life of the app so a session's reader
/// tasks survive the Swift call that opened them.
static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

/// One identity per directory, shared by the host and the viewer.
///
/// Two `DeviceRuntime`s over the same trust file would each write the whole
/// store on a change and could drop the other role's newest peer. Opening the
/// menu-bar host and connecting out at the same time must therefore share
/// this instance.
static RUNTIMES: OnceLock<Mutex<HashMap<PathBuf, RuntimeEntry>>> = OnceLock::new();

/// The identity and where its wrapping key came from.
type RuntimeEntry = (Arc<DeviceRuntime>, KeySource);

fn runtime() -> Result<&'static tokio::runtime::Runtime, ViewerFailure> {
    if let Some(runtime) = RUNTIME.get() {
        return Ok(runtime);
    }
    let built = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| ViewerFailure::Setup {
            message: format!("viewer runtime: {error}"),
        })?;
    let _ = RUNTIME.set(built);
    RUNTIME.get().ok_or_else(|| ViewerFailure::Setup {
        message: "viewer runtime was not installed".to_owned(),
    })
}

fn runtime_map() -> MutexGuard<'static, HashMap<PathBuf, RuntimeEntry>> {
    RUNTIMES
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Opens (once) or returns this app's identity and trust runtime.
///
/// The host and the viewer call this with the same directory, so a device
/// paired in either role is seen by the other and the trust file is written by
/// one instance only.
pub(crate) fn shared_runtime(
    device_dir: &Path,
    name: &str,
) -> Result<(Arc<DeviceRuntime>, KeySource), String> {
    let choice = if std::env::var_os("OYNA_FILE_KEYSTORE").is_some() {
        KeyStoreChoice::File
    } else {
        KeyStoreChoice::Auto
    };
    let mut runtimes = runtime_map();
    if let Some((runtime, source)) = runtimes.get(device_dir) {
        return Ok((Arc::clone(runtime), *source));
    }
    let (runtime, source) = keystore::open_runtime(device_dir, name, choice)?;
    let runtime = Arc::new(runtime);
    runtimes.insert(device_dir.to_path_buf(), (Arc::clone(&runtime), source));
    Ok((runtime, source))
}

/// A setup or connection failure the app can show.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum ViewerFailure {
    /// The identity, the runtime or the request could not be prepared.
    #[error("{message}")]
    Setup { message: String },
    /// The host refused or the network failed.
    #[error("{message}")]
    Connect { message: String },
    /// The file transfer was refused or failed.
    #[error("{message}")]
    Transfer { message: String },
}

/// How the viewer authenticates the host.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ViewerAuth {
    /// A device this Mac paired with before.
    Device,
    /// Mutual TLS outside the trust store; the host may only allow watching.
    OneOff,
    /// The long pairing code.
    Pinned { code: String },
    /// No TLS. Only a host that accepts anyone uses this.
    Plain,
}

/// Everything the app chooses before a session opens.
/// One of the host's displays, for the session's display picker.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerDisplay {
    /// Id that [`RemoteSession::select_display`] takes.
    pub id: u32,
    /// Name for the picker; may be empty.
    pub name: String,
    /// Native width in pixels.
    pub width: u16,
    /// Native height in pixels.
    pub height: u16,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerConfig {
    /// Host name or address.
    pub host: String,
    /// Control port, 5901 on both desktop hosts.
    pub port: u16,
    /// This app's identity and trust directory (shared with hosting).
    pub device_dir: String,
    /// The name other devices see.
    pub instance_name: String,
    /// How to authenticate the host.
    pub auth: ViewerAuth,
    /// Requested width in pixels.
    pub width: u16,
    /// Requested height in pixels.
    pub height: u16,
    /// Requested frame rate.
    pub fps: u16,
    /// Requested bitrate ceiling in kbps.
    pub bitrate_kbps: u32,
    /// `0` offers every codec; `1` H.264, `2` HEVC, `3` AV1.
    pub codec: u8,
    /// Ask for OYN2 video over UDP instead of OYN1 over TCP.
    pub udp: bool,
}

/// The geometry and transport the host agreed to.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerStreamInfo {
    /// Encoded width in pixels.
    pub width: u16,
    /// Encoded height in pixels.
    pub height: u16,
    /// Negotiated frame rate.
    pub fps: u16,
    /// `1` H.264, `2` HEVC, `3` AV1.
    pub codec: u8,
    /// Whether the control link is TLS.
    pub encrypted: bool,
    /// Whether video travels over OYN2/UDP.
    pub udp: bool,
    /// The width absolute pointer coordinates use.
    pub input_width: f32,
    /// The height absolute pointer coordinates use.
    pub input_height: f32,
}

impl ViewerStreamInfo {
    fn from_info(info: &StreamInfo) -> Self {
        let (input_width, input_height) = info.input_size();
        Self {
            width: info.width,
            height: info.height,
            fps: info.fps,
            codec: info.codec.wire_id(),
            encrypted: info.encrypted,
            udp: matches!(info.media, MediaTransport::Udp),
            input_width,
            input_height,
        }
    }
}

/// Media path and presentation efficiency stats (04-M7 / Phase 2 D11).
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct ViewerMediaPathStats {
    pub cpu_pixel_bytes: u64,
    pub gpu_copies: u64,
    pub blocking_waits: u64,
    pub bitstream_bytes: u64,
    pub allocations: u64,
    pub frames_waiting_for_present: u32,
    pub dropped_frames: u64,
    pub audio_underruns: u64,
    pub decode_ms: f64,
    pub present_latency_ms: f64,
    pub present_jitter_ms: f64,
    pub presentation_gaps: u64,
}

impl From<oyna_viewer::MediaPathStats> for ViewerMediaPathStats {
    fn from(s: oyna_viewer::MediaPathStats) -> Self {
        Self {
            cpu_pixel_bytes: s.cpu_pixel_bytes,
            gpu_copies: s.gpu_copies,
            blocking_waits: s.blocking_waits,
            bitstream_bytes: s.bitstream_bytes,
            allocations: s.allocations,
            frames_waiting_for_present: s.frames_waiting_for_present,
            dropped_frames: s.dropped_frames,
            audio_underruns: s.audio_underruns,
            decode_ms: s.decode_ms,
            present_latency_ms: s.present_latency_ms,
            present_jitter_ms: s.present_jitter_ms,
            presentation_gaps: s.presentation_gaps,
        }
    }
}

impl From<ViewerMediaPathStats> for oyna_viewer::MediaPathStats {
    fn from(s: ViewerMediaPathStats) -> Self {
        Self {
            cpu_pixel_bytes: s.cpu_pixel_bytes,
            gpu_copies: s.gpu_copies,
            blocking_waits: s.blocking_waits,
            bitstream_bytes: s.bitstream_bytes,
            allocations: s.allocations,
            frames_waiting_for_present: s.frames_waiting_for_present,
            dropped_frames: s.dropped_frames,
            audio_underruns: s.audio_underruns,
            decode_ms: s.decode_ms,
            present_latency_ms: s.present_latency_ms,
            present_jitter_ms: s.present_jitter_ms,
            presentation_gaps: s.presentation_gaps,
        }
    }
}

/// Link numbers for the session window's status line.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerMetrics {
    /// Latest round-trip time in milliseconds.
    pub rtt_ms: f64,
    /// Latest capture-to-send time reported by the host.
    pub encode_ms: f64,
    /// Latest host-to-viewer transit time.
    pub transit_ms: f64,
    /// Latest capture-to-viewer age.
    pub capture_age_ms: f64,
    /// Aggregate packet loss since the session opened, in percent.
    pub packet_loss_pct: f64,
    /// Completed pings.
    pub pongs: u64,
    /// Detailed media presentation and hardware path metrics (04-M7 / Phase 2 D11).
    pub media_path: Option<ViewerMediaPathStats>,
}

/// Called from the session's reader tasks.
///
/// Implementations must be thread-safe and must not block: copy the bytes and
/// hand decode/present work to the app's own queue. `on_closed` fires exactly
/// once when the session really ends; a network blip the viewer recovers from
/// reports `on_resume` instead.
#[uniffi::export(with_foreign)]
pub trait ViewerEvents: Send + Sync {
    /// The connection is open and its geometry is known.
    fn on_info(&self, info: ViewerStreamInfo);
    /// One encoded access unit, in decode order.
    fn on_video(&self, data: Vec<u8>, pts_us: u64, keyframe: bool);
    /// One Opus packet (or PCM body) on the video clock.
    fn on_audio(
        &self,
        data: Vec<u8>,
        pts_us: u64,
        sample_rate: u32,
        channels: u8,
        encoding: u8,
        samples_per_frame: u16,
    );
    /// The host's clipboard text.
    fn on_clipboard(&self, text: String);
    /// The host's picture is on this Mac's clipboard now, ready to paste.
    fn on_clipboard_picture(&self);
    /// A short message for the person.
    fn on_notice(&self, text: String);
    /// A network blip is being retried, or the link is back.
    fn on_resume(&self, text: String);
    /// The session really ended; `reason` is displayable.
    fn on_closed(&self, reason: String);
}

/// Decodes one Opus packet into interleaved little-endian `i16` PCM.
fn decode_opus(
    decoder: &Mutex<Option<opus_decoder::OpusDecoder>>,
    packet: &[u8],
    sample_rate: u32,
    channels: u8,
) -> Option<Vec<u8>> {
    let mut slot = decoder.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.is_none() {
        *slot = opus_decoder::OpusDecoder::new(sample_rate, usize::from(channels)).ok();
    }
    let decoder = slot.as_mut()?;
    let mut pcm = vec![0i16; decoder.max_frame_size_per_channel() * usize::from(channels)];
    let samples = decoder.decode(packet, &mut pcm, false).ok()?;
    pcm.truncate(samples * usize::from(channels));
    let mut bytes = Vec::with_capacity(pcm.len() * 2);
    for sample in pcm {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    Some(bytes)
}

struct SinkBridge {
    events: Arc<dyn ViewerEvents>,
    /// Opus decoder for the Mac viewer. The host sends 20 ms Opus packets;
    /// decoding here keeps AVFoundation out of the protocol path and gives
    /// Swift plain interleaved PCM to schedule.
    audio: Mutex<Option<opus_decoder::OpusDecoder>>,
    audio_packets: std::sync::atomic::AtomicU64,
    pictures: Arc<SharedPictures>,
}

/// This Mac's clipboard, for pictures.
struct MacDesk;

impl PictureDesk for MacDesk {
    fn sequence(&self) -> u64 {
        MacClipboard.change_count().unwrap_or_default()
    }

    fn read(&self) -> Option<Vec<u8>> {
        MacClipboard.read_picture()
    }

    fn write(&self, picture: &[u8]) -> bool {
        MacClipboard.write_picture(picture)
    }
}

/// Longest run of lost frames the decoder conceals. Past 60 ms the repeated
/// waveform sounds worse than a gap, so the rest stays silent.
const MAX_CONCEALED_FRAMES: u32 = 3;
const OPUS_FRAME_US: u64 = 20_000;

impl SinkBridge {
    /// Fills frames the jitter buffer declared lost with the decoder's packet
    /// loss concealment, timed just before the packet that follows them.
    fn conceal_lost_frames(&self, packet: &AudioPacket<'_>) {
        let count = packet.lost_before.min(MAX_CONCEALED_FRAMES);
        for index in 0..count {
            let Some(pcm) = decode_opus(&self.audio, &[], packet.sample_rate, packet.channels)
            else {
                return;
            };
            let behind = u64::from(count - index) * OPUS_FRAME_US;
            self.events.on_audio(
                pcm,
                packet.pts_us.saturating_sub(behind),
                packet.sample_rate,
                packet.channels,
                1,
                packet.samples_per_frame,
            );
        }
    }
}

impl SessionSink for SinkBridge {
    fn on_info(&self, info: &StreamInfo) {
        self.events.on_info(ViewerStreamInfo::from_info(info));
    }

    fn on_video(&self, frame: AccessUnit<'_>) {
        self.events
            .on_video(frame.data.to_vec(), frame.pts_us, frame.keyframe);
    }

    fn on_audio(&self, packet: AudioPacket<'_>) {
        let count = self.audio_packets.fetch_add(1, Ordering::Relaxed) + 1;
        if count <= 3 || count.is_multiple_of(500) {
            tracing::info!(
                packets = count,
                bytes = packet.data.len(),
                encoding = packet.encoding.wire_id(),
                rate = packet.sample_rate,
                channels = packet.channels,
                "viewer audio packet"
            );
        }
        if packet.encoding.wire_id() == 2 {
            self.conceal_lost_frames(&packet);
        }
        let (data, encoding) = if packet.encoding.wire_id() == 2 {
            match decode_opus(
                &self.audio,
                packet.data,
                packet.sample_rate,
                packet.channels,
            ) {
                Some(pcm) => (pcm, 1),
                None => return,
            }
        } else {
            (packet.data.to_vec(), packet.encoding.wire_id())
        };
        self.events.on_audio(
            data,
            packet.pts_us,
            packet.sample_rate,
            packet.channels,
            encoding,
            packet.samples_per_frame,
        );
    }

    fn takes_clipboard_pictures(&self) -> bool {
        self.pictures.wanted()
    }

    fn on_clipboard_picture(&self, picture: &[u8], _sync: bool) {
        let picture = picture.to_vec();
        let pictures = Arc::clone(&self.pictures);
        let events = Arc::clone(&self.events);
        // Decoding must not hold up the session's reader.
        let work = move || {
            if pictures.take_into(&MacDesk, &picture) {
                tracing::info!(bytes = picture.len(), "clipboard picture from the host");
                events.on_clipboard_picture();
            }
        };
        if let Err(error) = std::thread::Builder::new()
            .name("oyna-clipboard-receive".to_owned())
            .spawn(work)
        {
            tracing::warn!(%error, "no thread for a clipboard picture");
        }
    }

    fn on_clipboard(&self, text: &str) {
        if !text.is_empty() {
            self.pictures.forget();
        }
        self.events.on_clipboard(text.to_owned());
    }

    fn on_notice(&self, text: &str) {
        self.events.on_notice(text.to_owned());
    }

    fn on_resume(&self, progress: &ResumeProgress) {
        let text = match progress {
            ResumeProgress::Resuming { attempt, delay_ms } => {
                format!("Reconnecting (attempt {attempt}, in {delay_ms} ms)…")
            }
            ResumeProgress::Resumed { downtime_ms } => {
                format!("Reconnected after {downtime_ms} ms")
            }
        };
        self.events.on_resume(text);
    }

    fn on_closed(&self, reason: &CloseReason) {
        self.events.on_closed(reason.to_string());
    }
}

/// One open viewer session. Dropping it closes the link.
#[derive(Debug, uniffi::Object)]
pub struct RemoteSession {
    handle: SessionHandle,
    /// The one file drop this session may have running, polled by the shell.
    files: Mutex<Option<FileTransfer>>,
    /// What this Mac's clipboard and the host's last agreed on.
    pictures: Arc<SharedPictures>,
}

#[uniffi::export]
impl RemoteSession {
    /// Open a session and wait for the handshake.
    ///
    /// Call this off the main thread: the host may take a few seconds to
    /// answer, and a one-off request waits for a person on the host.
    #[uniffi::constructor]
    pub fn connect(
        config: ViewerConfig,
        events: Arc<dyn ViewerEvents>,
    ) -> Result<Arc<Self>, ViewerFailure> {
        let request = request_from(&config)?;
        let runtime = runtime()?;
        let viewer = match &config.auth {
            ViewerAuth::Plain => ViewerRuntime::new(),
            ViewerAuth::Device | ViewerAuth::OneOff | ViewerAuth::Pinned { .. } => {
                let (device, source) =
                    shared_runtime(Path::new(&config.device_dir), &config.instance_name)
                        .map_err(|message| ViewerFailure::Setup { message })?;
                tracing::info!(store = source.name(), "opened the viewer identity");
                ViewerRuntime::with_device(device)
            }
        };
        let pictures = Arc::new(SharedPictures::default());
        let sink = Arc::new(SinkBridge {
            events,
            audio: Mutex::new(None),
            audio_packets: std::sync::atomic::AtomicU64::new(0),
            pictures: Arc::clone(&pictures),
        });
        let handle = runtime
            .block_on(viewer.connect(&request, sink))
            .map_err(|error| ViewerFailure::Connect {
                message: error.to_string(),
            })?;
        tracing::info!(
            host = %config.host,
            port = config.port,
            "viewer session opened"
        );
        Ok(Arc::new(Self {
            handle,
            files: Mutex::new(None),
            pictures,
        }))
    }

    /// Pointer motion, buttons, wheel or relative motion.
    ///
    /// `action` is `0` move, `1` down, `2` up, `3` scroll, `4` relative. The
    /// other values are the VNC mask (`1` left, `2` middle, `4` right).
    pub fn send_pointer(
        &self,
        x: u16,
        y: u16,
        buttons: u8,
        action: u8,
        scroll_x: i16,
        scroll_y: i16,
    ) {
        let action = match action {
            1 => PointerAction::Down,
            2 => PointerAction::Up,
            3 => PointerAction::Scroll,
            4 => PointerAction::Relative,
            _ => PointerAction::Move,
        };
        self.handle.send_pointer(PointerEvent {
            x,
            y,
            buttons,
            action,
            scroll_x,
            scroll_y,
        });
    }

    /// A key press (`down = true`) or release, as an X11 keysym.
    pub fn send_key(&self, down: bool, keysym: u32) {
        self.handle.send_key(down, keysym);
    }

    /// Ask the host for a new bitrate ceiling in kbps.
    pub fn set_bitrate(&self, bitrate_kbps: u32) {
        self.handle.set_bitrate(bitrate_kbps);
    }

    /// Ask for an IDR, for example after the window was hidden.
    pub fn request_keyframe(&self) {
        self.handle.request_keyframe();
    }

    /// Switch host audio on or off.
    pub fn set_audio(&self, enabled: bool) {
        self.handle.set_audio(enabled, true);
    }

    /// Send this Mac's clipboard text to the host.
    pub fn send_clipboard(&self, text: String) -> Result<(), ViewerFailure> {
        self.handle
            .send_clipboard(&text)
            .map_err(|error| ViewerFailure::Connect {
                message: error.to_string(),
            })?;
        self.pictures.forget();
        Ok(())
    }

    /// Send the picture on this Mac's clipboard. `again` sends it even when the
    /// host has it, because the person asked.
    ///
    /// Returns whether a picture went; `false` when there is none, the host has
    /// it, or its clipboard takes only text. Encodes the picture first, so call
    /// it off the main thread.
    pub fn send_clipboard_picture(&self, again: bool) -> bool {
        if !self.handle.clipboard_pictures_offered() {
            return false;
        }
        if again {
            self.pictures.forget();
        }
        let mut sent = false;
        self.pictures.send_from(&MacDesk, |picture| {
            match self.handle.send_clipboard_picture(picture) {
                Ok(()) => sent = true,
                Err(error) => tracing::warn!(%error, "the clipboard picture was not sent"),
            }
            tracing::info!(bytes = picture.len(), sent, "clipboard picture to the host");
            sent
        });
        sent
    }

    /// Ask the host to send its clipboard, text or a picture, because the
    /// person asked for it.
    pub fn request_clipboard(&self) {
        self.pictures.want();
        self.pictures.forget();
        self.handle.request_clipboard();
    }

    /// Look at the host's clipboard without being asked. A picture this Mac has
    /// already does not come again.
    pub fn refresh_clipboard(&self) {
        self.pictures.want();
        self.handle.refresh_clipboard();
    }

    /// Turn automatic clipboard sync on or off. The host offers it to a paired
    /// device only and ignores it otherwise; with it on, every copy on the
    /// host arrives without asking, text through `on_clipboard` and a picture
    /// straight on this Mac's clipboard.
    pub fn set_clipboard_sync(&self, on: bool) {
        if on {
            self.pictures.want();
        }
        self.handle.set_clipboard_sync(on);
    }

    /// The displays the host can switch between; empty until it has sent its
    /// capabilities.
    pub fn displays(&self) -> Vec<ViewerDisplay> {
        self.handle
            .displays()
            .into_iter()
            .map(|display| ViewerDisplay {
                id: display.id,
                name: display.name,
                width: display.width,
                height: display.height,
            })
            .collect()
    }

    pub fn draw_mark(&self, kind: u8, point: u32) {
        self.handle.draw_mark(kind, point);
    }

    /// Ask the host to show another of its displays.
    pub fn select_display(&self, display_id: u32) {
        self.handle.select_display(display_id);
    }

    /// The current link numbers.
    pub fn metrics(&self) -> ViewerMetrics {
        let metrics = self.handle.metrics();
        ViewerMetrics {
            rtt_ms: metrics.rtt_ms,
            encode_ms: metrics.encode_ms,
            transit_ms: metrics.transit_ms,
            capture_age_ms: metrics.capture_age_ms,
            packet_loss_pct: metrics.packet_loss_pct,
            pongs: metrics.pongs,
            media_path: metrics.media_path.map(ViewerMediaPathStats::from),
        }
    }

    /// Update presentation and media path telemetry (04-M7 / Phase 2 D11).
    pub fn set_media_path_stats(&self, stats: ViewerMediaPathStats) {
        self.handle.set_media_path_stats(stats.into());
    }

    /// Send a multi-touch contact event (Phase 2 D5).
    #[allow(clippy::too_many_arguments)]
    pub fn send_touch(
        &self,
        touch_id: u32,
        x: u16,
        y: u16,
        action: u8,
        pressure: u16,
        major_axis: u16,
        minor_axis: u16,
    ) {
        self.handle.send_touch(&oyna_protocol::TouchEvent {
            touch_id,
            x,
            y,
            action,
            pressure,
            major_axis,
            minor_axis,
        });
    }

    /// Send a stylus/pen contact event (Phase 2 D5).
    #[allow(clippy::too_many_arguments)]
    pub fn send_pen(
        &self,
        x: u16,
        y: u16,
        pressure: u16,
        tilt_x: i8,
        tilt_y: i8,
        buttons: u8,
        action: u8,
    ) {
        self.handle.send_pen(&oyna_protocol::PenEvent {
            x,
            y,
            pressure,
            tilt_x,
            tilt_y,
            buttons,
            action,
        });
    }

    /// Pause or resume session video streaming (Phase 2 D5).
    pub fn set_paused(&self, paused: bool) {
        self.handle.set_paused(paused);
    }

    /// Check if this session is currently paused.
    pub fn is_paused(&self) -> bool {
        self.handle.is_paused()
    }

    /// Whether this session was opened as a speculative pre-connection (Phase 2 D8).
    pub fn is_preconnected(&self) -> bool {
        self.handle.is_preconnected()
    }

    /// Activate a pre-connected session when the user clicks or taps to open (Phase 2 D8).
    pub fn activate(&self) {
        self.handle.activate();
    }

    /// Trigger manual fallback from UDP video to TLS TCP video (Phase 2 D7).
    pub fn trigger_tcp_fallback(&self) {
        self.handle.trigger_tcp_fallback();
    }

    /// Send files to the host, which asks its person before accepting.
    ///
    /// The transfer runs in the background; poll [`Self::file_progress`] for
    /// the percentage and the outcome. One drop at a time per session.
    pub fn send_files(&self, paths: Vec<String>) -> Result<(), ViewerFailure> {
        if paths.is_empty() {
            return Err(ViewerFailure::Transfer {
                message: "no files were given".to_owned(),
            });
        }
        let mut slot = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = slot.as_ref()
            && existing.progress().state != TransferState::Finished
        {
            return Err(ViewerFailure::Transfer {
                message: "another file transfer is already running".to_owned(),
            });
        }
        // Starting a transfer spawns its writer on the viewer runtime; the
        // Swift caller is not inside it, so enter it explicitly.
        let runtime = runtime()?;
        let _entered = runtime.enter();
        let transfer = self
            .handle
            .send_files(paths, Arc::new(SilentFileListener))
            .map_err(file_failure)?;
        *slot = Some(transfer);
        Ok(())
    }

    /// How the running file drop is doing, or `None` before the first one.
    pub fn file_progress(&self) -> Option<ViewerFileProgress> {
        let slot = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        let transfer = slot.as_ref()?;
        Some(ViewerFileProgress::from(&transfer.progress()))
    }

    /// Stop the running drop; the host deletes its partial file.
    pub fn cancel_files(&self) {
        let slot = self.files.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(transfer) = slot.as_ref()
            && transfer.progress().state != TransferState::Finished
        {
            transfer.cancel();
        }
    }

    /// Close the link. `on_closed` fires once.
    pub fn close(&self) {
        self.handle.close();
    }
}

/// One file drop's progress, as the session window shows it.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerFileProgress {
    /// `0` offering, `1` sending, `2` finished.
    pub state: u8,
    /// `0` none, `1` complete, `2` cancelled, `3` host cancelled,
    /// `4` disconnected, `5` failed.
    pub outcome: u8,
    /// Files offered.
    pub files: u32,
    /// Sum of the offered sizes.
    pub total_bytes: u64,
    /// Bytes handed to the connection.
    pub sent_bytes: u64,
    /// Bytes the host has acknowledged writing.
    pub written_bytes: u64,
    /// A sentence for the status line.
    pub detail: String,
}

impl From<&oyna_viewer::FileTransferSnapshot> for ViewerFileProgress {
    fn from(snapshot: &oyna_viewer::FileTransferSnapshot) -> Self {
        let state = match snapshot.state {
            TransferState::Offering => 0,
            TransferState::Sending => 1,
            TransferState::Finished => 2,
        };
        let (outcome, detail) = match snapshot.outcome.as_ref() {
            None => (0, describe_transfer(snapshot, None)),
            Some(result) => {
                let code = match result {
                    TransferOutcome::Complete { .. } => 1,
                    TransferOutcome::Cancelled => 2,
                    TransferOutcome::HostCancelled { .. } => 3,
                    TransferOutcome::Disconnected => 4,
                    _ => 5,
                };
                (code, describe_transfer(snapshot, Some(result)))
            }
        };
        Self {
            state,
            outcome,
            files: u32::try_from(snapshot.files.len()).unwrap_or(u32::MAX),
            total_bytes: snapshot.total_bytes,
            sent_bytes: snapshot.sent_bytes,
            written_bytes: snapshot.written_bytes,
            detail,
        }
    }
}

fn describe_transfer(
    snapshot: &oyna_viewer::FileTransferSnapshot,
    outcome: Option<&TransferOutcome>,
) -> String {
    let noun = if snapshot.files.len() == 1 {
        "file"
    } else {
        "files"
    };
    match outcome {
        None => {
            let percent = snapshot
                .written_bytes
                .saturating_mul(100)
                .checked_div(snapshot.total_bytes)
                .unwrap_or(0);
            format!("Sending {} {noun}… {percent}%", snapshot.files.len())
        }
        Some(TransferOutcome::Complete { saved }) => {
            format!("Sent {saved} {noun} to the remote computer")
        }
        Some(TransferOutcome::Cancelled) => "File transfer cancelled".to_owned(),
        Some(TransferOutcome::HostCancelled { .. }) => {
            "The other computer cancelled the transfer".to_owned()
        }
        Some(TransferOutcome::Disconnected) => {
            "The session ended during the file transfer".to_owned()
        }
        Some(TransferOutcome::Failed { error }) => format!("File transfer failed: {error}"),
        Some(_) => "File transfer ended".to_owned(),
    }
}

fn file_failure(error: ViewerError) -> ViewerFailure {
    ViewerFailure::Transfer {
        message: error.to_string(),
    }
}

/// Progress is polled, so the engine's listener is intentionally empty.
struct SilentFileListener;

impl FileTransferListener for SilentFileListener {}

fn request_from(config: &ViewerConfig) -> Result<ConnectRequest, ViewerFailure> {
    if config.host.trim().is_empty() {
        return Err(ViewerFailure::Setup {
            message: "the host address is empty".to_owned(),
        });
    }
    if config.port == 0 {
        return Err(ViewerFailure::Setup {
            message: "the control port is zero".to_owned(),
        });
    }
    let auth = match &config.auth {
        ViewerAuth::Device => oyna_viewer::Auth::Device,
        ViewerAuth::OneOff => oyna_viewer::Auth::OneOff,
        ViewerAuth::Plain => oyna_viewer::Auth::Plain,
        ViewerAuth::Pinned { code } => {
            let key =
                oyna_pairing::PairingKey::parse(code).map_err(|error| ViewerFailure::Setup {
                    message: format!("pairing code: {error}"),
                })?;
            oyna_viewer::Auth::Pinned(key)
        }
    };
    let codec = match config.codec {
        1 => CodecRequest::Single(Codec::H264),
        2 => CodecRequest::Single(Codec::Hevc),
        3 => CodecRequest::Single(Codec::Av1),
        _ => CodecRequest::Offer(CodecSet::ALL),
    };
    let mut request = ConnectRequest::new(config.host.trim(), config.port);
    request.auth = auth;
    request.codec = codec;
    request.width = config.width.max(1);
    request.height = config.height.max(1);
    request.fps = config.fps.max(1);
    request.bitrate_kbps = config.bitrate_kbps.max(1);
    request.media = if config.udp {
        MediaTransport::Udp
    } else {
        MediaTransport::Tcp
    };
    Ok(request)
}

/// A host found on the local network.
#[derive(Debug, Clone, uniffi::Record)]
pub struct DiscoveredHost {
    /// The neutral label the host advertises, or the trusted device's real
    /// name when resolved against an open trust store.
    pub name: String,
    /// IPv4 or IPv6 address, as text.
    pub host: String,
    /// Control port.
    pub port: u16,
    /// `host`, `loginwindow` or `unknown`.
    pub role: String,
    /// `pinned-tls13`, `legacy` or `unknown`.
    pub security: String,
    /// Whether this host matched a trusted device's `rid` during discovery.
    pub paired: bool,
}

/// An already resolved service from the system Bonjour browser or Oyna UDP.
/// The Mac never parses raw mDNS packets or probes a subnet for TCP listeners.
#[derive(Debug, Clone, uniffi::Record)]
pub struct NearbyService {
    pub name: String,
    pub addresses: Vec<String>,
    pub port: u16,
    pub role: String,
    pub security: String,
    pub rid: Option<String>,
}

/// Limited fallback for networks that block Bonjour. Runs off the UI thread.
#[uniffi::export]
pub fn probe_broadcast_services() -> Vec<NearbyService> {
    let local = oyna_bonjour_discovery::get_local_ip_set();
    oyna_bonjour_discovery::probe_broadcast(Duration::from_millis(500), &local)
        .into_iter()
        .map(|host| NearbyService {
            name: host.name,
            addresses: vec![host.ip],
            port: host.port,
            role: host.role,
            security: host.security,
            rid: host.rid,
        })
        .collect()
}

/// Bonjour precedes the fallback, so it wins when both saw the same endpoint.
fn merge_services(
    services: Vec<NearbyService>,
    local: &std::collections::HashSet<std::net::IpAddr>,
) -> Vec<OynaHost> {
    let mut hosts: Vec<OynaHost> = Vec::new();
    for service in services {
        if service.port == 0 || service.name.trim().is_empty() {
            continue;
        }
        let Some(ip) =
            oyna_bonjour_discovery::service_address(&service.addresses, service.port, local)
        else {
            continue;
        };
        let ip = ip.to_string();
        let rid = service
            .rid
            .as_deref()
            .and_then(oyna_core::rid_from_hex)
            .map(|id| oyna_core::rid_hex(&id));
        if hosts
            .iter()
            .any(|h| (h.ip == ip && h.port == service.port) || (rid.is_some() && h.rid == rid))
        {
            continue;
        }
        hosts.push(OynaHost {
            name: service.name,
            ip,
            port: service.port,
            role: service.role,
            paired: service.security == "pinned-tls13",
            security: service.security,
            rid,
            state: None,
            features: Vec::new(),
            codecs: Vec::new(),
            device_id: None,
            drop: None,
        });
    }
    hosts
}

/// Keep address selection and trusted advertising ID resolution in the core.
#[uniffi::export]
pub fn resolve_nearby_hosts(services: Vec<NearbyService>) -> Vec<DiscoveredHost> {
    if services.is_empty() {
        return Vec::new();
    }
    let mut hosts = merge_services(services, &oyna_bonjour_discovery::get_local_ip_set());
    if hosts.iter().all(|host| host.rid.is_none()) {
        return hosts.into_iter().map(DiscoveredHost::from).collect();
    }
    let now = std::time::SystemTime::now();
    let trusted: Vec<_> = {
        let runtimes = runtime_map();
        for (runtime, _) in runtimes.values() {
            oyna_bonjour_discovery::remove_own_hosts(&mut hosts, runtime.advertising_key(), now);
        }
        runtimes
            .values()
            .flat_map(|(runtime, _)| match keystore::list_devices(runtime) {
                Ok(devices) => devices,
                Err(message) => {
                    tracing::warn!(%message, "failed to list trusted devices for discovery");
                    Vec::new()
                }
            })
            .collect()
    };
    if !trusted.is_empty() {
        let _resolved = oyna_bonjour_discovery::resolve_trusted_hosts(&mut hosts, &trusted, now);
    }
    hosts.into_iter().map(DiscoveredHost::from).collect()
}

/// Speculatively pre-connects to a host on hover while on mains power (Phase 2 D8).
/// Returns true if standby session is created or already present in the pool.
#[uniffi::export]
pub fn pre_connect_host(config: ViewerConfig) -> Result<bool, ViewerFailure> {
    let request = request_from(&config)?;
    let runtime = runtime()?;
    let viewer = match &config.auth {
        ViewerAuth::Plain => ViewerRuntime::new(),
        ViewerAuth::Device | ViewerAuth::OneOff | ViewerAuth::Pinned { .. } => {
            let (device, _) = shared_runtime(Path::new(&config.device_dir), &config.instance_name)
                .map_err(|message| ViewerFailure::Setup { message })?;
            ViewerRuntime::with_device(device)
        }
    };
    runtime
        .block_on(viewer.pre_connect(&request))
        .map_err(|error| ViewerFailure::Connect {
            message: error.to_string(),
        })
}

/// One still picture of a paired device's screen, for its device card.
#[derive(Debug, Clone, uniffi::Record)]
pub struct ViewerThumbnail {
    /// `1` H.264, `2` HEVC, `3` AV1: decode with the same decoder as a stream.
    pub codec: u8,
    pub width: u16,
    pub height: u16,
    /// One keyframe (Annex-B with parameter sets, or an AV1 temporal unit).
    pub keyframe: Vec<u8>,
}

/// Fetches one still picture of a paired device's screen (`CONTROL_THUMBNAIL`).
/// Only [`ViewerAuth::Device`] is accepted. Blocks for up to a few seconds:
/// call it off the main thread, and at most every few seconds per device.
#[uniffi::export]
pub fn fetch_thumbnail(config: ViewerConfig) -> Result<ViewerThumbnail, ViewerFailure> {
    if !matches!(config.auth, ViewerAuth::Device) {
        return Err(ViewerFailure::Setup {
            message: "thumbnails are only fetched from paired devices".to_owned(),
        });
    }
    let request = request_from(&config)?;
    let runtime = runtime()?;
    let (device, _) = shared_runtime(Path::new(&config.device_dir), &config.instance_name)
        .map_err(|message| ViewerFailure::Setup { message })?;
    let viewer = ViewerRuntime::with_device(device);
    let thumbnail = runtime
        .block_on(viewer.fetch_thumbnail(&request))
        .map_err(|error| ViewerFailure::Connect {
            message: error.to_string(),
        })?;
    Ok(ViewerThumbnail {
        codec: thumbnail.codec.wire_id(),
        width: thumbnail.width,
        height: thumbnail.height,
        keyframe: thumbnail.keyframe,
    })
}

/// Cancels any active pre-connected standby session (Phase 2 D8).
#[uniffi::export]
pub fn cancel_pre_connect() {
    ViewerRuntime::new().cancel_pre_connect();
}

impl From<OynaHost> for DiscoveredHost {
    fn from(host: OynaHost) -> Self {
        Self {
            name: host.name,
            host: host.ip,
            port: host.port,
            role: host.role,
            security: host.security,
            paired: host.paired,
        }
    }
}

/// The pairing comparison, driven by the Mac app's window.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum PairingChoice {
    /// The codes match: save the host one-to-one.
    AcceptSaved,
    /// The codes match: add the host to My Devices.
    AcceptMine,
    /// The codes match, for this visit only: nothing is stored.
    AcceptOnce,
    /// They do not match, or the person cancelled.
    Reject,
    /// Show this device's code and let the other person type it.
    ShowOnly,
    /// The other device shows a code; this one was typed.
    EnterCode { code: String },
}

/// The same status values `oyna-win-ffi` uses.
#[derive(Debug, Clone, uniffi::Enum)]
pub enum PairingOutcome {
    /// The host was saved one-to-one in this Mac's trust store.
    Paired,
    /// The host was added to My Devices in this Mac's trust store.
    PairedMine,
    /// Either person chose "Just this once": the host is trusted for this
    /// visit only and is not in the trust store. Connect now; the next visit
    /// needs a new code.
    PairedOnce,
    /// The comparison was rejected on one of the screens.
    Declined,
    /// The network or the protocol failed; `detail` says why.
    Failed { detail: String },
}

/// What the pairing window shows.
#[uniffi::export(with_foreign)]
pub trait PairingEvents: Send + Sync {
    /// Both screens must show the same digits and the same four emblems.
    fn on_request(&self, peer_name: String, digits: String, shapes: Vec<u8>, colors: Vec<u8>);
    /// Fires once. Release the handle after this.
    fn on_result(&self, outcome: PairingOutcome);
}

struct PairingPromptBridge {
    shared: Arc<PairingShared>,
}

struct PairingShared {
    cancelled: AtomicBool,
    prompt: Mutex<Option<oneshot::Sender<PairingAnswer>>>,
    events: Arc<dyn PairingEvents>,
}

impl PairingShared {
    fn answer(&self, choice: PairingChoice) {
        tracing::info!(choice = ?choice, "viewer pairing: answer");
        let answer = match choice {
            PairingChoice::AcceptSaved => PairingAnswer::Accept(oyna_core::PairingTier::Saved),
            PairingChoice::AcceptMine => PairingAnswer::Accept(oyna_core::PairingTier::Mine),
            PairingChoice::AcceptOnce => PairingAnswer::Accept(oyna_core::PairingTier::Once),
            PairingChoice::Reject => PairingAnswer::Reject,
            PairingChoice::ShowOnly => PairingAnswer::ShowOnly,
            PairingChoice::EnterCode { code } => PairingAnswer::EnterCode(code),
        };
        let Some(sender) = self
            .prompt
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            tracing::warn!("viewer pairing: answer with no pending request");
            return;
        };
        if sender.send(answer).is_err() {
            tracing::warn!("viewer pairing: the request had already ended");
        }
    }
}

impl PairingPrompt for PairingPromptBridge {
    fn confirm<'a>(
        &'a self,
        request: PairingRequest,
    ) -> Pin<Box<dyn Future<Output = PairingAnswer> + Send + 'a>> {
        Box::pin(async move {
            if self.shared.cancelled.load(Ordering::Acquire) {
                return PairingAnswer::Reject;
            }
            let (sender, receiver) = oneshot::channel();
            *self
                .shared
                .prompt
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(sender);
            let mut shapes = [0u8; 4];
            let mut colors = [0u8; 4];
            for (index, byte) in request.emblem_seed.iter().take(4).enumerate() {
                shapes[index] = byte & 7;
                colors[index] = (byte >> 3) & 7;
            }
            self.shared.events.on_request(
                request.peer_name,
                request.digits,
                shapes.to_vec(),
                colors.to_vec(),
            );
            receiver.await.unwrap_or(PairingAnswer::Reject)
        })
    }
}

/// Where to pair and with which identity.
#[derive(Debug, Clone, uniffi::Record)]
pub struct PairingConfig {
    /// Host name or address.
    pub host: String,
    /// Control port.
    pub port: u16,
    /// This app's identity and trust directory (shared with hosting).
    pub device_dir: String,
    /// The name the host sees.
    pub instance_name: String,
}

/// One pairing attempt with another computer.
#[derive(uniffi::Object)]
pub struct ViewerPairing {
    shared: Arc<PairingShared>,
}

impl std::fmt::Debug for ViewerPairing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ViewerPairing")
    }
}

#[uniffi::export]
impl ViewerPairing {
    /// Starts the comparison on its own thread and returns at once.
    #[uniffi::constructor]
    pub fn start(
        config: PairingConfig,
        events: Arc<dyn PairingEvents>,
    ) -> Result<Arc<Self>, ViewerFailure> {
        if config.host.trim().is_empty() || config.port == 0 {
            return Err(ViewerFailure::Setup {
                message: "the host address and port are required".to_owned(),
            });
        }
        let (device, source) = shared_runtime(Path::new(&config.device_dir), &config.instance_name)
            .map_err(|message| ViewerFailure::Setup { message })?;
        tracing::info!(store = source.name(), "opened the pairing identity");
        let shared = Arc::new(PairingShared {
            cancelled: AtomicBool::new(false),
            prompt: Mutex::new(None),
            events,
        });
        let runtime = runtime()?;
        let bridge = Arc::new(PairingPromptBridge {
            shared: Arc::clone(&shared),
        });
        let host = config.host.trim().to_owned();
        let port = config.port;
        let task_shared = Arc::clone(&shared);
        runtime.spawn(async move {
            let shared = task_shared;
            let address = format!("{host}:{port}");
            let stream =
                match tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(&address))
                    .await
                {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(error)) => {
                        shared.events.on_result(PairingOutcome::Failed {
                            detail: format!("could not reach {address}: {error}"),
                        });
                        return;
                    }
                    Err(_) => {
                        shared.events.on_result(PairingOutcome::Failed {
                            detail: "the host did not answer".to_owned(),
                        });
                        return;
                    }
                };
            match oyna_device::pair_with_choice(stream, &device, &*bridge).await {
                Ok((peer, tier)) => {
                    tracing::info!(device = %peer.name, ?tier, "paired with a host");
                    shared.events.on_result(match tier {
                        oyna_core::PairingTier::Once => PairingOutcome::PairedOnce,
                        oyna_core::PairingTier::Saved => PairingOutcome::Paired,
                        oyna_core::PairingTier::Mine => PairingOutcome::PairedMine,
                    });
                }
                Err(oyna_device::DeviceError::Declined) => {
                    shared.events.on_result(PairingOutcome::Declined);
                }
                Err(error) => {
                    shared.events.on_result(PairingOutcome::Failed {
                        detail: error.to_string(),
                    });
                }
            }
        });
        Ok(Arc::new(Self { shared }))
    }

    /// Answer the comparison shown by `on_request`.
    pub fn answer(&self, choice: PairingChoice) {
        self.shared.answer(choice);
    }

    /// Stop waiting; a pending comparison is rejected.
    pub fn cancel(&self) {
        self.shared.cancelled.store(true, Ordering::Release);
        self.shared.answer(PairingChoice::Reject);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bonjour_wins_over_broadcast_and_invalid_endpoints_are_ignored() {
        let service = NearbyService {
            name: "Studio".into(),
            addresses: vec!["bad".into(), "2001:db8::4".into(), "192.0.2.7".into()],
            port: 5901,
            role: "loginwindow".into(),
            security: "unknown".into(),
            rid: Some("0123456789ABCDEF".into()),
        };
        let hosts = merge_services(
            vec![
                NearbyService {
                    port: 0,
                    ..service.clone()
                },
                NearbyService {
                    addresses: vec!["invalid".into(), "0.0.0.0".into()],
                    ..service.clone()
                },
                service.clone(),
                NearbyService {
                    addresses: vec!["192.0.2.8".into()],
                    rid: Some("0123456789abcdef".into()),
                    ..service.clone()
                },
                NearbyService {
                    rid: None,
                    ..service
                },
            ],
            &std::collections::HashSet::new(),
        );
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].ip, "192.0.2.7");
        assert_eq!(hosts[0].role, "loginwindow");
        assert!(!hosts[0].paired);
    }

    #[test]
    fn opus_packets_become_interleaved_pcm() {
        let mut encoder = oyna_host_macos::opus::OpusFrameEncoder::new(64_000).expect("encoder");
        let samples: Vec<i16> = (0..960)
            .map(|i| ((f64::from(i) * 0.05).sin() * 8_000.0) as i16)
            .flat_map(|value| [value, value])
            .collect();
        let packet = encoder.encode(&samples).expect("encode");
        let decoder = Mutex::new(None);
        let pcm = decode_opus(&decoder, &packet, 48_000, 2).expect("decode");
        assert_eq!(pcm.len(), 960 * 2 * 2);
        assert!(pcm.as_chunks::<2>().0.iter().any(|pair| pair != &[0, 0]));
    }

    #[test]
    fn an_empty_packet_after_audio_conceals_one_frame() {
        let mut encoder = oyna_host_macos::opus::OpusFrameEncoder::new(128_000).expect("encoder");
        let decoder = Mutex::new(None);
        for frame in 0..5 {
            let samples: Vec<i16> = (0..960)
                .map(|i| (((f64::from(frame * 960 + i)) * 0.05).sin() * 8_000.0) as i16)
                .flat_map(|value| [value, value])
                .collect();
            let packet = encoder.encode(&samples).expect("encode");
            decode_opus(&decoder, &packet, 48_000, 2).expect("decode");
        }
        let concealed = decode_opus(&decoder, &[], 48_000, 2).expect("conceal");
        assert_eq!(concealed.len(), 960 * 2 * 2, "one 20 ms frame");
        assert!(
            concealed
                .as_chunks::<2>()
                .0
                .iter()
                .any(|pair| pair != &[0, 0])
        );
    }
}

/// Receives local PCM only. No screen session or input methods are exposed.
#[uniffi::export(with_foreign)]
pub trait ListenEvents: Send + Sync {
    fn on_pcm(&self, data: Vec<u8>);
    fn on_end(&self);
}

#[derive(Debug, uniffi::Object)]
pub struct RemoteListener {
    task: tokio::task::JoinHandle<()>,
}

impl Drop for RemoteListener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[uniffi::export]
impl RemoteListener {
    /// Run off the main thread since opening the identity may require an unlock.
    #[uniffi::constructor]
    pub fn start(
        host: String,
        port: u16,
        device_dir: String,
        name: String,
        key: Vec<u8>,
        events: Arc<dyn ListenEvents>,
    ) -> Result<Arc<Self>, ViewerFailure> {
        let expected = key.try_into().map_err(|_| ViewerFailure::Setup {
            message: "invalid audio source".into(),
        })?;
        let (device, _) = shared_runtime(Path::new(&device_dir), &name)
            .map_err(|message| ViewerFailure::Setup { message })?;
        let viewer = ViewerRuntime::with_device(device);
        let task = runtime()?.spawn(async move {
            let decoder = Mutex::new(None);
            let _ = viewer
                .listen(&host, port, expected, |packet| {
                    if let Some(data) =
                        decode_opus(&decoder, packet.data, packet.sample_rate, packet.channels)
                    {
                        events.on_pcm(data);
                    }
                })
                .await;
            events.on_end();
        });
        Ok(Arc::new(Self { task }))
    }

    pub fn stop(&self) {
        self.task.abort();
    }
}
