//! Viewer sessions over the `oyna-viewer` engine.
//!
//! The C# side never opens a socket. `oyna_session_connect` parses and
//! validates a request, hands it to [`oyna_viewer::ViewerRuntime`] on the
//! crate's tokio runtime, and returns a handle immediately. State, stream
//! information and access units come back through callbacks; `OynaSession`
//! methods are cheap enough to call from a UI thread because they only take a
//! short lock or push into the viewer's bounded queue.

use std::cell::Cell;
#[cfg(windows)]
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::path::PathBuf;
use std::ptr;
#[cfg(windows)]
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use oyna_device::DeviceRuntime;
use oyna_pairing::PairingKey;
use oyna_protocol::MouseAction;
use oyna_transport::codec::{Codec, CodecSet};
use oyna_viewer::{
    AccessUnit, AudioPacket, Auth, CloseReason, CodecRequest, ConnectRequest, FileTransfer,
    FileTransferError, FileTransferListener, GamepadState, InputSpace, MediaTransport, ModeSource,
    PadKind, PointerEvent, ResumeProgress, SessionHandle, SessionMode, SessionSink, SharedPictures,
    StreamInfo, StreamMetricsSnapshot, TransferOutcome, TransferState, ViewerError, ViewerRuntime,
};
use tokio::runtime::Runtime;

use crate::clipboard_pictures;
use crate::identity::OynaIdentity;
use crate::strings::{c_string, fail, fail_message, read_string};
use crate::{
    OYNA_AUTH_DEVICE, OYNA_AUTH_ONE_OFF, OYNA_AUTH_PINNED, OYNA_AUTH_PLAIN, OYNA_CODEC_MASK_ALL,
    OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_ERROR_NOT_AVAILABLE,
    OYNA_ERROR_NOT_CONNECTED, OYNA_MODE_DESK, OYNA_MODE_GAME, OYNA_MODE_SOURCE_AUTO,
    OYNA_MODE_SOURCE_CONTROLLER, OYNA_MODE_SOURCE_FULLSCREEN, OYNA_MODE_SOURCE_MANUAL, OYNA_OK,
    OYNA_STATE_CLOSED, OYNA_STATE_CONNECTING, OYNA_STATE_FAILED, OYNA_STATE_RESUMING,
    OYNA_STATE_STREAMING, OYNA_TRANSPORT_UDP,
};

/// Longest accepted host name or address, in bytes.
const MAX_HOST_BYTES: usize = 255;
/// Longest accepted pairing code, in bytes (the encoded key is 88).
const MAX_PAIRING_CODE_BYTES: usize = 128;
/// Longest accepted pad name, in bytes (the wire limit is 64).
const MAX_PAD_NAME_BYTES: usize = oyna_protocol::gamepad::MAX_PAD_NAME;
/// The largest frame dimension a host is asked for.
const MAX_DIMENSION: u16 = 7_680;
/// The largest frame rate a host is asked for.
const MAX_FPS: u16 = 240;
/// The largest bitrate ceiling a host is asked for.
const MAX_BITRATE_KBPS: u32 = 1_000_000;
/// The protocol's clipboard limit, in bytes.
const MAX_CLIPBOARD_BYTES: usize = oyna_protocol::CLIPBOARD_LIMIT;
/// The most files one drop may offer.
const MAX_FILES_PER_DROP: usize = 64;
/// The longest accepted local path, in UTF-8 bytes (Windows allows 32k UTF-16).
const MAX_FILE_PATH_BYTES: usize = 32_768;

/// One session's tokio runtime, created on first use. Two worker threads are
/// enough for the control socket; the viewer creates no per-session threads.
static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();

/// Which session each presenter's input belongs to. The presenter's C
/// callbacks pass its opaque handle as `owner`, so several session windows can
/// run at once and each popup still reaches its own socket.
#[cfg(windows)]
static PRESENTER_SESSIONS: LazyLock<Mutex<HashMap<usize, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn runtime() -> Result<&'static Runtime, &'static str> {
    match RUNTIME.get_or_init(|| Runtime::new().map_err(|error| error.to_string())) {
        Ok(runtime) => Ok(runtime),
        Err(message) => Err(message.as_str()),
    }
}

/// What the C# connect form passes in.
///
/// `host` is an IPv4 address or host name (no colon); `pairing_code` is read
/// only for [`OYNA_AUTH_PINNED`]. `codec_mask` `0` means "exactly `codec`",
/// the legacy hello the Tauri app sends; otherwise `codec` is ignored and the
/// mask is the complete list this viewer can decode.
#[repr(C)]
pub struct OynaConnectRequest {
    /// Host name or IPv4 address, NUL-terminated UTF-8.
    pub host: *const c_char,
    /// Long pairing code, or null unless `auth` is `OYNA_AUTH_PINNED`.
    pub pairing_code: *const c_char,
    /// Control port; 5901 on both hosts. Must not be zero.
    pub port: u16,
    /// Requested width in pixels, 1 to 7680.
    pub width: u16,
    /// Requested height in pixels, 1 to 7680.
    pub height: u16,
    /// Requested frame rate, 1 to 240.
    pub fps: u16,
    /// Requested bitrate ceiling in kbps, 1 to 1,000,000.
    pub bitrate_kbps: u32,
    /// One of `OYNA_AUTH_*`.
    pub auth: i32,
    /// Encoder quality hint, 0 for the host default, otherwise 50 to 95.
    pub quality: u8,
    /// `OYNA_TRANSPORT_TCP` or `OYNA_TRANSPORT_UDP`.
    pub transport: u8,
    /// Wire id used when `codec_mask` is zero.
    pub codec: u8,
    /// Codec capability mask; zero for a single-codec hello.
    pub codec_mask: u8,
}

impl std::fmt::Debug for OynaConnectRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaConnectRequest")
            .field("port", &self.port)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("fps", &self.fps)
            .field("bitrate_kbps", &self.bitrate_kbps)
            .field("auth", &self.auth)
            .field("transport", &self.transport)
            .field("codec", &self.codec)
            .field("codec_mask", &self.codec_mask)
            .finish_non_exhaustive()
    }
}

/// What `helloAck` agreed to, flattened for C#.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OynaStreamInfo {
    /// Host display id, for a future picker.
    pub display_id: u32,
    /// Encoded width in pixels.
    pub width: u16,
    /// Encoded height in pixels.
    pub height: u16,
    /// Negotiated frame rate.
    pub fps: u16,
    /// Host OYN2 sender port; `0` when the host predates it.
    pub udp_source_port: u16,
    /// Host desktop width in points, from `helloAck`.
    pub point_width: f32,
    /// Host desktop height in points.
    pub point_height: f32,
    /// Encoded codec (`OYNA_CODEC_*`).
    pub codec: u8,
    /// Control connection is TLS.
    pub encrypted: u8,
    /// `OYNA_TRANSPORT_*` actually negotiated.
    pub transport: u8,
    /// `0` = pointer coordinates are video pixels, `1` = desktop points.
    pub input_space: u8,
    /// The host reads sealed UDP NACKs on its sender port.
    pub uplink_nack: u8,
    /// Padding; always zero.
    pub reserved: [u8; 3],
}

impl OynaStreamInfo {
    fn from_viewer(info: &StreamInfo) -> Self {
        Self {
            display_id: info.display_id,
            width: info.width,
            height: info.height,
            fps: info.fps,
            udp_source_port: info.udp_source_port,
            point_width: info.point_width,
            point_height: info.point_height,
            codec: info.codec.wire_id(),
            encrypted: u8::from(info.encrypted),
            transport: match info.media {
                MediaTransport::Tcp => crate::OYNA_TRANSPORT_TCP,
                MediaTransport::Udp => OYNA_TRANSPORT_UDP,
            },
            input_space: match info.input_space {
                InputSpace::VideoPixels => 0,
                InputSpace::DesktopPoints => 1,
            },
            uplink_nack: u8::from(info.uplink_nack),
            reserved: [0; 3],
        }
    }
}

/// One encoded access unit, borrowed for the duration of the callback.
#[repr(C)]
pub struct OynaAccessUnit {
    /// Presentation time in microseconds on the session's media epoch.
    pub pts_us: u64,
    /// Annex-B (H.264/HEVC) or OBU (AV1) bytes; valid only during the callback.
    pub data: *const u8,
    /// Byte length of `data`.
    pub len: usize,
    /// Non-zero for an IDR or AV1 keyframe.
    pub keyframe: u8,
    /// Padding; always zero.
    pub reserved: [u8; 7],
}

impl std::fmt::Debug for OynaAccessUnit {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaAccessUnit")
            .field("pts_us", &self.pts_us)
            .field("len", &self.len)
            .field("keyframe", &self.keyframe)
            .finish_non_exhaustive()
    }
}

/// One audio packet, borrowed for the duration of the callback.
#[repr(C)]
pub struct OynaAudioPacket {
    /// Presentation time in microseconds, on the same clock as video.
    pub pts_us: u64,
    /// Interleaved little-endian `i16` PCM, or one Opus packet.
    pub data: *const u8,
    /// Byte length of `data`.
    pub len: usize,
    /// Sample rate in Hz (48000 on both hosts).
    pub sample_rate: u32,
    /// Frames the jitter buffer declared lost immediately before this one.
    pub lost_before: u32,
    /// Samples per Opus frame; `0` when unknown.
    pub samples_per_frame: u16,
    /// Channel count (2 on both hosts).
    pub channels: u8,
    /// `1` PCM, `2` Opus (`oyna_protocol::AudioEncoding`).
    pub encoding: u8,
}

impl std::fmt::Debug for OynaAudioPacket {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaAudioPacket")
            .field("pts_us", &self.pts_us)
            .field("len", &self.len)
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("encoding", &self.encoding)
            .finish_non_exhaustive()
    }
}

/// The viewer's link statistics, as `oyna_session_metrics` returns them.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OynaMetrics {
    /// Latest round-trip time in milliseconds.
    pub rtt_ms: f64,
    /// Latest capture-to-send time reported by the host.
    pub encode_ms: f64,
    /// Latest host-to-viewer transit time.
    pub transit_ms: f64,
    /// Latest capture-to-viewer age.
    pub capture_age_ms: f64,
    /// p95 of the RTT samples still in the window.
    pub rtt_p95_ms: f64,
    /// p95 of the encode samples.
    pub encode_p95_ms: f64,
    /// p95 of the transit samples.
    pub transit_p95_ms: f64,
    /// p95 of the capture-age samples.
    pub capture_age_p95_ms: f64,
    /// Aggregate packet loss since the session opened, in percent.
    pub packet_loss_pct: f64,
    /// p95 of the per-report loss percentages.
    pub packet_loss_p95_pct: f64,
    /// Completed `ping`/`pong` round trips.
    pub pongs: u64,
}

impl OynaMetrics {
    fn from_viewer(snapshot: StreamMetricsSnapshot) -> Self {
        Self {
            rtt_ms: snapshot.rtt_ms,
            encode_ms: snapshot.encode_ms,
            transit_ms: snapshot.transit_ms,
            capture_age_ms: snapshot.capture_age_ms,
            rtt_p95_ms: snapshot.rtt_p95_ms,
            encode_p95_ms: snapshot.encode_p95_ms,
            transit_p95_ms: snapshot.transit_p95_ms,
            capture_age_p95_ms: snapshot.capture_age_p95_ms,
            packet_loss_pct: snapshot.packet_loss_pct,
            packet_loss_p95_pct: snapshot.packet_loss_p95_pct,
            pongs: snapshot.pongs,
        }
    }
}

/// Hardware media pipeline counters and efficiency stats (04-M7 / D11).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OynaMediaPathStats {
    pub cpu_pixel_bytes: u64,
    pub gpu_copies: u64,
    pub blocking_waits: u64,
    pub bitstream_bytes: u64,
    pub allocations: u64,
    pub frames_waiting_for_present: u32,
    pub reserved: u32,
    pub dropped_frames: u64,
    pub audio_underruns: u64,
    pub decode_ms: f64,
    pub present_latency_ms: f64,
    pub present_jitter_ms: f64,
    pub presentation_gaps: u64,
}

impl OynaMediaPathStats {
    fn from_media_path(stats: oyna_viewer::MediaPathStats) -> Self {
        Self {
            cpu_pixel_bytes: stats.cpu_pixel_bytes,
            gpu_copies: stats.gpu_copies,
            blocking_waits: stats.blocking_waits,
            bitstream_bytes: stats.bitstream_bytes,
            allocations: stats.allocations,
            frames_waiting_for_present: stats.frames_waiting_for_present,
            reserved: 0,
            dropped_frames: stats.dropped_frames,
            audio_underruns: stats.audio_underruns,
            decode_ms: stats.decode_ms,
            present_latency_ms: stats.present_latency_ms,
            present_jitter_ms: stats.present_jitter_ms,
            presentation_gaps: stats.presentation_gaps,
        }
    }
}

/// File-drop progress, polled by the shell while a drop runs.
///
/// Polling instead of a progress callback keeps the C# side free of delegate
/// lifetimes: the drop UI already has a timer for the metrics line.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct OynaFileProgress {
    /// The wire transfer id.
    pub transfer_id: u32,
    /// `0` offering, `1` sending, `2` finished, `3` no transfer.
    pub state: i32,
    /// `0` none, `1` complete, `2` cancelled, `3` cancelled by the host,
    /// `4` disconnected, `5` failed.
    pub outcome: i32,
    /// Files offered.
    pub files: u32,
    /// Sum of the offered sizes.
    pub total_bytes: u64,
    /// Bytes handed to the connection.
    pub sent_bytes: u64,
    /// Bytes the host has acknowledged writing.
    pub written_bytes: u64,
}

/// State changes. `detail` is a NUL-terminated UTF-8 message for `FAILED`, and
/// null otherwise; it lives only for the callback.
pub type OynaStateCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, state: i32, detail: *const c_char)>;

/// The negotiated stream description, once per session, before any frame.
pub type OynaInfoCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, info: *const OynaStreamInfo)>;

/// One encoded video access unit. Decode on a worker thread; the bytes are
/// borrowed and must be copied or consumed before returning.
pub type OynaVideoCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, unit: *const OynaAccessUnit)>;

/// One audio packet. The bytes are borrowed like video's.
pub type OynaAudioCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, packet: *const OynaAudioPacket)>;

/// The host's clipboard text, borrowed for the duration of the callback.
pub type OynaClipboardCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, text: *const c_char)>;

/// One short human-readable host notice ("the screen is locked", ...).
pub type OynaNoticeCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, text: *const c_char)>;

/// The host asked a pad's motors to run (Phase 3 plan 03).
///
/// `low` is the large motor and `high` the small one, both `0..=65535`;
/// `(0, 0)` is a stop, sent when the host says so or when its ttl passed
/// without a refresh, so a lost stop never leaves a pad buzzing. Called from a
/// viewer thread, so it must not block.
pub type OynaRumbleCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, pad: u8, low: u16, high: u16)>;

/// The session mode changed, and the host confirmed it (Phase 3 plan 02).
///
/// `source` is one of the `OYNA_MODE_SOURCE_*` values, which is what the "Game
/// mode" chip and its Undo action need.
pub type OynaModeCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, mode: i32, source: i32)>;

/// The game on the host took the mouse, or gave it back (Phase 3 plan 07 M6).
///
/// `captured` is `1` when the host's cursor is hidden *and* confined to a
/// region smaller than its display, which is what a first-person game does when
/// it takes the mouse for aiming. The shell asks [`oyna_auto_relative`] what to
/// do; a manual toggle still wins. Called from a viewer thread, and only when
/// the state changes.
pub type OynaCursorCapturedCallback =
    Option<unsafe extern "C" fn(user_data: *mut c_void, captured: i32)>;

/// A picture from the host is on this PC's clipboard now, ready to paste.
/// Called from a thread of the DLL's own.
pub type OynaClipboardPictureCallback = Option<unsafe extern "C" fn(user_data: *mut c_void)>;

/// The callbacks a session reports through. `on_state` is required; the rest
/// may be null. `user_data` is passed back untouched.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct OynaSessionCallbacks {
    /// Required. Called from a viewer thread.
    pub on_state: OynaStateCallback,
    /// Optional.
    pub on_info: OynaInfoCallback,
    /// Optional.
    pub on_video: OynaVideoCallback,
    /// Optional.
    pub on_audio: OynaAudioCallback,
    /// Optional: the host sent its clipboard.
    pub on_clipboard: OynaClipboardCallback,
    /// Optional: a user-facing notice from the host.
    pub on_notice: OynaNoticeCallback,
    /// Optional: the host asked a pad's motors to run (Phase 3 plan 03).
    pub on_rumble: OynaRumbleCallback,
    /// Optional: the session mode changed and the host confirmed it (plan 02).
    pub on_mode: OynaModeCallback,
    /// Optional: the host's cursor was captured or released (plan 07 M6).
    pub on_cursor_captured: OynaCursorCapturedCallback,
    /// Optional: the host's picture was put on this PC's clipboard (ABI 24).
    pub on_clipboard_picture: OynaClipboardPictureCallback,
    /// Passed back to every callback.
    pub user_data: *mut c_void,
}

impl std::fmt::Debug for OynaSessionCallbacks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaSessionCallbacks")
            .field("has_state", &self.on_state.is_some())
            .field("has_info", &self.on_info.is_some())
            .field("has_video", &self.on_video.is_some())
            .field("has_audio", &self.on_audio.is_some())
            .field("has_rumble", &self.on_rumble.is_some())
            .field("has_mode", &self.on_mode.is_some())
            .field("has_cursor", &self.on_cursor_captured.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
struct SessionEvents {
    on_state: OynaStateCallback,
    on_info: OynaInfoCallback,
    on_video: OynaVideoCallback,
    on_audio: OynaAudioCallback,
    on_clipboard: OynaClipboardCallback,
    on_notice: OynaNoticeCallback,
    on_rumble: OynaRumbleCallback,
    on_mode: OynaModeCallback,
    on_cursor_captured: OynaCursorCapturedCallback,
    on_clipboard_picture: OynaClipboardPictureCallback,
    /// The C# pointer as an integer: keeps the shared state thread-safe, and
    /// it is turned back into a pointer only inside the callback.
    user_data: usize,
}

thread_local! {
    /// How many session callbacks this thread is inside, so a free made from
    /// one does not wait for itself.
    static CALLBACK_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// The longest free waits for a running callback to return.
const FREE_WAIT: Duration = Duration::from_secs(2);

/// Counts one running callback until it returns.
struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) struct SessionInner {
    state: AtomicI32,
    /// Set by disconnect/free; suppresses callbacks that have not started yet.
    cancelled: AtomicBool,
    /// Set by free alone: no callback starts after it, not even the final
    /// state, because the caller may free its `user_data` right after.
    freed: AtomicBool,
    /// Callbacks running now, so free can wait for them to return before the
    /// caller frees what they touch (the window's handle, its presenter).
    in_flight: AtomicUsize,
    handle: Mutex<Option<SessionHandle>>,
    /// The last `helloAck`, used to scale presenter pixels into the host's
    /// pointer space. `None` until `STREAMING`.
    info: Mutex<Option<OynaStreamInfo>>,
    /// The running (or just-finished) file drop the shell polls. One transfer
    /// per session, which is what the viewer engine allows.
    files: Mutex<Option<FileTransfer>>,
    /// The finished transfer's human-readable outcome, for the status line.
    file_detail: Mutex<Option<CString>>,
    /// Pictures between this PC's clipboard and the host's.
    pub(crate) pictures: SharedPictures,
    events: SessionEvents,
}

impl SessionInner {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn lock_handle(&self) -> MutexGuard<'_, Option<SessionHandle>> {
        self.handle.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_info(&self) -> MutexGuard<'_, Option<OynaStreamInfo>> {
        self.info.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_files(&self) -> MutexGuard<'_, Option<FileTransfer>> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_file_detail(&self) -> MutexGuard<'_, Option<CString>> {
        self.file_detail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Map a pointer position from stream pixels (what the native presenter
    /// reports) to the space the host asked for in `helloAck`.
    // The clamps above keep both values inside `0.0 ..= u16::MAX`, so the
    // casts cannot lose a sign or truncate a useful digit.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn pointer_position(&self, x: u16, y: u16) -> (u16, u16) {
        let info = *self.lock_info();
        let Some(info) = info else {
            return (x, y);
        };
        if info.input_space != 1 || info.width == 0 || info.height == 0 {
            return (x, y);
        }
        if info.point_width <= 0.0 || info.point_height <= 0.0 {
            return (x, y);
        }
        let scale_x = info.point_width / f32::from(info.width);
        let scale_y = info.point_height / f32::from(info.height);
        let max_x = (info.point_width - 1.0).max(0.0);
        let max_y = (info.point_height - 1.0).max(0.0);
        let mapped_x = (f32::from(x) * scale_x).round().clamp(0.0, max_x);
        let mapped_y = (f32::from(y) * scale_y).round().clamp(0.0, max_y);
        (mapped_x as u16, mapped_y as u16)
    }

    fn user_data(&self) -> *mut c_void {
        // The integer is the pointer the caller passed to
        // `oyna_session_connect`, still valid until the final state callback.
        ptr::with_exposed_provenance_mut(self.events.user_data)
    }

    /// Runs one callback into the caller, unless the session was freed.
    /// Free waits for every call that started here to return.
    fn call(&self, invoke: impl FnOnce(*mut c_void)) {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _running = InFlight(&self.in_flight);
        if self.freed.load(Ordering::SeqCst) {
            return;
        }
        CALLBACK_DEPTH.with(|depth| depth.set(depth.get() + 1));
        invoke(self.user_data());
        CALLBACK_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }

    /// Tells the shell that the host's picture is on this PC's clipboard.
    pub(crate) fn clipboard_picture_arrived(&self) {
        if self.is_cancelled() {
            return;
        }
        if let Some(callback) = self.events.on_clipboard_picture {
            self.call(|user_data| {
                // SAFETY: validated non-null; the caller owns `user_data`.
                unsafe { callback(user_data) };
            });
        }
    }

    /// Stops every later callback and waits for the running ones, so the
    /// caller can free its window right after. A free from inside a callback
    /// cannot wait for itself, and a callback stuck in the caller for longer
    /// than [`FREE_WAIT`] is left to finish on its own.
    fn shut_callbacks(&self) {
        self.freed.store(true, Ordering::SeqCst);
        if CALLBACK_DEPTH.with(Cell::get) > 0 {
            return;
        }
        let started = Instant::now();
        while self.in_flight.load(Ordering::SeqCst) > 0 {
            if started.elapsed() > FREE_WAIT {
                tracing::warn!("a callback is still running after free; not waiting longer");
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn emit_state(&self, state: i32, detail: Option<&str>) {
        self.state.store(state, Ordering::SeqCst);
        let Some(callback) = self.events.on_state else {
            return;
        };
        let detail = detail.map(c_string);
        let pointer = detail.as_ref().map_or(ptr::null(), |value| value.as_ptr());
        self.call(|user_data| {
            // SAFETY: `on_state` was validated non-null and the caller keeps
            // it callable for the session's lifetime; `detail` is alive for
            // the call.
            unsafe { callback(user_data, state, pointer) };
        });
    }
}

/// One session. Opaque to C#.
pub struct OynaSession {
    inner: Arc<SessionInner>,
}

impl std::fmt::Debug for OynaSession {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OynaSession")
            .field("state", &self.inner.state.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

struct FfiSink {
    inner: Arc<SessionInner>,
}

impl SessionSink for FfiSink {
    fn on_info(&self, info: &StreamInfo) {
        if self.inner.is_cancelled() {
            return;
        }
        let record = OynaStreamInfo::from_viewer(info);
        *self.inner.lock_info() = Some(record);
        if let Some(callback) = self.inner.events.on_info {
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; the record is borrowed for the call.
                unsafe { callback(user_data, &raw const record) };
            });
        }
        self.inner.emit_state(OYNA_STATE_STREAMING, None);
    }

    fn on_video(&self, frame: AccessUnit<'_>) {
        if self.inner.is_cancelled() {
            return;
        }
        let Some(callback) = self.inner.events.on_video else {
            return;
        };
        let unit = OynaAccessUnit {
            pts_us: frame.pts_us,
            data: frame.data.as_ptr(),
            len: frame.data.len(),
            keyframe: u8::from(frame.keyframe),
            reserved: [0; 7],
        };
        self.inner.call(|user_data| {
            // SAFETY: validated non-null; the unit and its bytes are borrowed for
            // the duration of the call by the header's contract.
            unsafe { callback(user_data, &raw const unit) };
        });
    }

    fn on_audio(&self, packet: AudioPacket<'_>) {
        if self.inner.is_cancelled() {
            return;
        }
        let Some(callback) = self.inner.events.on_audio else {
            return;
        };
        let record = OynaAudioPacket {
            pts_us: packet.pts_us,
            data: packet.data.as_ptr(),
            len: packet.data.len(),
            sample_rate: packet.sample_rate,
            lost_before: packet.lost_before,
            samples_per_frame: packet.samples_per_frame,
            channels: packet.channels,
            encoding: packet.encoding.wire_id(),
        };
        self.inner.call(|user_data| {
            // SAFETY: validated non-null; the record and its bytes are borrowed for
            // the duration of the call.
            unsafe { callback(user_data, &raw const record) };
        });
    }

    fn on_clipboard(&self, text: &str) {
        if self.inner.is_cancelled() {
            return;
        }
        if !text.is_empty() {
            self.inner.pictures.forget();
        }
        if let Some(callback) = self.inner.events.on_clipboard {
            let text = c_string(text);
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; `text` outlives the call.
                unsafe { callback(user_data, text.as_ptr()) };
            });
        }
    }

    fn takes_clipboard_pictures(&self) -> bool {
        self.inner.pictures.wanted()
    }

    fn on_clipboard_picture(&self, picture: &[u8], _sync: bool) {
        if self.inner.is_cancelled() {
            return;
        }
        clipboard_pictures::receive(&self.inner, picture.to_vec());
    }

    fn on_rumble(&self, pad: u8, low: u16, high: u16) {
        if self.inner.is_cancelled() {
            return;
        }
        if let Some(callback) = self.inner.events.on_rumble {
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; the arguments are plain values.
                unsafe { callback(user_data, pad, low, high) };
            });
        }
    }

    fn on_mode(&self, mode: oyna_viewer::SessionMode, source: oyna_viewer::ModeSource) {
        if self.inner.is_cancelled() {
            return;
        }
        if let Some(callback) = self.inner.events.on_mode {
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; the arguments are plain values.
                unsafe { callback(user_data, mode_i32(mode), mode_source_i32(source)) };
            });
        }
    }

    fn on_notice(&self, text: &str) {
        if self.inner.is_cancelled() {
            return;
        }
        if let Some(callback) = self.inner.events.on_notice {
            let text = c_string(text);
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; `text` outlives the call.
                unsafe { callback(user_data, text.as_ptr()) };
            });
        }
    }

    fn on_cursor_captured(&self, captured: bool) {
        if self.inner.is_cancelled() {
            return;
        }
        if let Some(callback) = self.inner.events.on_cursor_captured {
            self.inner.call(|user_data| {
                // SAFETY: validated non-null; the argument is a plain value.
                unsafe { callback(user_data, i32::from(captured)) };
            });
        }
    }

    fn on_resume(&self, progress: &ResumeProgress) {
        if self.inner.is_cancelled() {
            return;
        }
        match progress {
            ResumeProgress::Resuming { attempt, delay_ms } => {
                let detail = format!("attempt {attempt} in {delay_ms} ms");
                self.inner.emit_state(OYNA_STATE_RESUMING, Some(&detail));
            }
            ResumeProgress::Resumed { downtime_ms } => {
                let detail = format!("resumed after {downtime_ms} ms");
                self.inner.emit_state(OYNA_STATE_STREAMING, Some(&detail));
            }
        }
    }

    fn on_closed(&self, reason: &CloseReason) {
        if reason.is_clean() {
            self.inner.emit_state(OYNA_STATE_CLOSED, None);
        } else {
            self.inner.emit_state(OYNA_STATE_FAILED, reason.detail());
        }
    }
}

pub(crate) struct ParsedConnect {
    pub(crate) request: ConnectRequest,
    pub(crate) identity: Option<Arc<DeviceRuntime>>,
}

/// Open a session. Returns immediately.
///
/// Writes `OYNA_STATE_CONNECTING` into the handle's state and starts the
/// socket work on a worker. The first callback is `STREAMING` (with `on_info`
/// immediately before it) or `FAILED`; a later disconnect produces `CLOSED`.
/// There is no `CONNECTING` callback: the caller already knows.
///
/// # Safety
///
/// `request` must point to a readable [`OynaConnectRequest`] whose strings are
/// NUL-terminated and live for the call. `identity` must be null or a live
/// handle from [`crate::oyna_identity_open`]. `callbacks` must point to a
/// readable [`OynaSessionCallbacks`] whose function pointers and `user_data`
/// stay valid until the session reports `CLOSED` or `FAILED` and is freed.
/// `out_error` must be null or point to a writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_connect(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
    callbacks: *const OynaSessionCallbacks,
    out_error: *mut i32,
) -> *mut OynaSession {
    // SAFETY: pointers satisfy the public function contract.
    unsafe { start_viewer(request, identity, callbacks, out_error, None) }
}

/// Opens an audio-only connection pinned to a personal device.
///
/// # Safety
/// As for [`oyna_session_connect`]. `key` must point to 32 readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_listen(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
    callbacks: *const OynaSessionCallbacks,
    out_error: *mut i32,
    key: *const [u8; 32],
) -> *mut OynaSession {
    // SAFETY: a non-null key is readable for the call.
    let Some(key) = (unsafe { key.as_ref() }) else {
        // SAFETY: the error pointer is writable or null.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "missing listener key",
                out_error,
            )
        };
        return ptr::null_mut();
    };
    // SAFETY: all pointers satisfy the same contract as connect.
    unsafe { start_viewer(request, identity, callbacks, out_error, Some(*key)) }
}

unsafe fn start_viewer(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
    callbacks: *const OynaSessionCallbacks,
    out_error: *mut i32,
    listen: Option<[u8; 32]>,
) -> *mut OynaSession {
    if callbacks.is_null() {
        // SAFETY: `out_error` is null or writable, per this function's contract.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_session_connect: callbacks is required",
                out_error,
            );
        }
        return ptr::null_mut();
    }
    // SAFETY: non-null and readable for the call, per this function's contract.
    let callbacks = unsafe { *callbacks };
    if callbacks.on_state.is_none() {
        // SAFETY: `out_error` is null or writable, per this function's contract.
        unsafe {
            fail(
                OYNA_ERROR_INVALID_ARGUMENT,
                "oyna_session_connect: on_state is required",
                out_error,
            );
        }
        return ptr::null_mut();
    }
    // SAFETY: both pointers follow this function's contract.
    let parsed = match unsafe { parse_request(request, identity) } {
        Ok(parsed) => parsed,
        Err(message) => {
            // SAFETY: `out_error` is null or writable, per this function's contract.
            unsafe { fail(OYNA_ERROR_INVALID_ARGUMENT, &message, out_error) };
            return ptr::null_mut();
        }
    };
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(message) => {
            // SAFETY: `out_error` is null or writable, per this function's contract.
            unsafe {
                fail(
                    OYNA_ERROR_INTERNAL,
                    &format!("could not create the session runtime: {message}"),
                    out_error,
                );
            }
            return ptr::null_mut();
        }
    };

    let viewer = match parsed.identity {
        Some(device) => ViewerRuntime::with_device(device),
        None => ViewerRuntime::new(),
    };
    let inner = Arc::new(SessionInner {
        state: AtomicI32::new(OYNA_STATE_CONNECTING),
        cancelled: AtomicBool::new(false),
        freed: AtomicBool::new(false),
        in_flight: AtomicUsize::new(0),
        handle: Mutex::new(None),
        info: Mutex::new(None),
        files: Mutex::new(None),
        file_detail: Mutex::new(None),
        pictures: SharedPictures::default(),
        events: SessionEvents {
            on_state: callbacks.on_state,
            on_info: callbacks.on_info,
            on_video: callbacks.on_video,
            on_audio: callbacks.on_audio,
            on_clipboard: callbacks.on_clipboard,
            on_notice: callbacks.on_notice,
            on_rumble: callbacks.on_rumble,
            on_mode: callbacks.on_mode,
            on_cursor_captured: callbacks.on_cursor_captured,
            on_clipboard_picture: callbacks.on_clipboard_picture,
            user_data: callbacks.user_data.addr(),
        },
    });
    if let Some(key) = listen {
        runtime.spawn(run_listener(
            Arc::clone(&inner),
            viewer,
            parsed.request,
            key,
        ));
    } else {
        runtime.spawn(run_connect(Arc::clone(&inner), viewer, parsed.request));
    }
    Box::into_raw(Box::new(OynaSession { inner }))
}

async fn run_listener(
    inner: Arc<SessionInner>,
    viewer: ViewerRuntime,
    request: ConnectRequest,
    key: [u8; 32],
) {
    if request.auth != Auth::Device {
        inner.emit_state(OYNA_STATE_FAILED, Some("device identity required"));
        return;
    }
    let sink = FfiSink {
        inner: Arc::clone(&inner),
    };
    let mut started = false;
    let receive = viewer.listen(&request.host, request.port, key, |packet| {
        if !started {
            started = true;
            inner.emit_state(OYNA_STATE_STREAMING, None);
        }
        sink.on_audio(packet);
    });
    tokio::select! {
        result = receive => match result {
            Ok(()) => inner.emit_state(OYNA_STATE_CLOSED, None),
            Err(error) => inner.emit_state(OYNA_STATE_FAILED, Some(&error)),
        },
        () = async { while !inner.is_cancelled() { tokio::time::sleep(Duration::from_millis(100)).await; } } => inner.emit_state(OYNA_STATE_CLOSED, None),
    }
}

async fn run_connect(inner: Arc<SessionInner>, viewer: ViewerRuntime, request: ConnectRequest) {
    tracing::info!(
        host = %request.host,
        port = request.port,
        transport = ?request.media,
        "opening a session"
    );
    let sink: Arc<dyn SessionSink> = Arc::new(FfiSink {
        inner: Arc::clone(&inner),
    });
    match viewer.connect(&request, sink).await {
        Ok(handle) => {
            if inner.is_cancelled() {
                handle.close();
                return;
            }
            let raced = {
                let mut slot = inner.lock_handle();
                *slot = Some(handle);
                // The handle now exists, so a disconnect that raced the
                // connect can close it here instead of leaving it running.
                inner.is_cancelled()
            };
            if raced {
                let handle = inner.lock_handle().take();
                if let Some(handle) = handle {
                    handle.close();
                }
            }
        }
        Err(error) => {
            tracing::warn!(%error, "session connect failed");
            inner.emit_state(OYNA_STATE_FAILED, Some(&error.to_string()));
        }
    }
}

/// Disconnect and stop the session's tasks.
///
/// Idempotent and safe to call while the connect is still in flight: the
/// worker closes the handle as soon as it exists. `on_state` then reports
/// `CLOSED` (or the reason the reader saw). Returns `OYNA_OK`, or
/// `OYNA_ERROR_INVALID_ARGUMENT` for null.
///
/// # Safety
///
/// `session` must be null or a pointer from [`oyna_session_connect`] that has
/// not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_disconnect(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract; `as_ref` is
    // checked, so a null handle takes the error path.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_disconnect: session is required",
        );
    };
    session.inner.cancelled.store(true, Ordering::Release);
    if let Some(transfer) = session.inner.lock_files().take()
        && transfer.progress().state != TransferState::Finished
    {
        transfer.cancel();
    }
    let handle = session.inner.lock_handle().take();
    if let Some(handle) = handle {
        handle.close();
    }
    OYNA_OK
}

/// Free the handle. Safe to call with null and at any time, also while the
/// session is still open: it closes the session, starts no callback after it
/// (not even `CLOSED`) and returns once the callbacks already running have
/// returned, so the caller may free `user_data` straight after.
///
/// # Safety
///
/// `session` must be null or a pointer from [`oyna_session_connect`] that has
/// not been freed yet.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_free(session: *mut OynaSession) {
    if session.is_null() {
        return;
    }
    // SAFETY: non-null and produced by `Box::into_raw` in connect, not freed.
    let session = unsafe { Box::from_raw(session) };
    session.inner.cancelled.store(true, Ordering::Release);
    if let Some(transfer) = session.inner.lock_files().take()
        && transfer.progress().state != TransferState::Finished
    {
        transfer.cancel();
    }
    let handle = session.inner.lock_handle().take();
    if let Some(handle) = handle {
        handle.close();
    }
    // Tasks still running hold their own `Arc<SessionInner>`, so dropping the
    // box cannot free state they use. No callback starts after this, and the
    // running ones have returned, so the caller may free its `user_data`.
    session.inner.shut_callbacks();
}

/// The current state, one of `OYNA_STATE_*`; `-1` for a null handle.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_state(session: *const OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        crate::strings::set_last_error("oyna_session_state: session is required");
        return -1;
    };
    session.inner.state.load(Ordering::SeqCst)
}

/// Copy the latest link statistics. Live from the first second of a session;
/// before the first `pong` every value is zero.
///
/// Returns `OYNA_OK`, `OYNA_ERROR_INVALID_ARGUMENT` for a null handle or
/// output, or `OYNA_ERROR_NOT_CONNECTED` before the handshake completes.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_metrics` must point to a writable [`OynaMetrics`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_metrics(
    session: *const OynaSession,
    out_metrics: *mut OynaMetrics,
) -> i32 {
    if out_metrics.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_metrics: out_metrics is required",
        );
    }
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_metrics: session is required",
        );
    };
    let snapshot = {
        let handle = session.inner.lock_handle();
        let Some(handle) = handle.as_ref() else {
            return fail_message(
                OYNA_ERROR_NOT_CONNECTED,
                "the session has not finished connecting",
            );
        };
        handle.metrics()
    };
    // SAFETY: `out_metrics` is writable per this function's contract.
    unsafe { *out_metrics = OynaMetrics::from_viewer(snapshot) };
    OYNA_OK
}

/// Copy the latest media path efficiency statistics (04-M7 / D11).
///
/// Returns `OYNA_OK`, `OYNA_ERROR_INVALID_ARGUMENT` for a null handle or
/// output, or `OYNA_ERROR_NOT_CONNECTED` before the handshake completes.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_stats` must point to a writable [`OynaMediaPathStats`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_media_path_stats(
    session: *const OynaSession,
    out_stats: *mut OynaMediaPathStats,
) -> i32 {
    if out_stats.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_media_path_stats: out_stats is required",
        );
    }
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_media_path_stats: session is required",
        );
    };
    let snapshot = {
        let handle = session.inner.lock_handle();
        let Some(handle) = handle.as_ref() else {
            return fail_message(
                OYNA_ERROR_NOT_CONNECTED,
                "the session has not finished connecting",
            );
        };
        handle.metrics()
    };
    let media_path = snapshot.media_path.unwrap_or_default();
    // SAFETY: `out_stats` is writable per this function's contract.
    unsafe { *out_stats = OynaMediaPathStats::from_media_path(media_path) };
    OYNA_OK
}

/// Send one pointer event.
///
/// `action` is `OYNA_MOUSE_*`; `x`/`y` are stream pixels for absolute events
/// (the DLL scales them to the host's pointer space) or signed deltas encoded
/// as `u16` for `OYNA_MOUSE_RELATIVE`. `buttons` is the VNC mask (1 left,
/// 2 middle, 4 right).
///
/// Returns `OYNA_OK`, `OYNA_ERROR_INVALID_ARGUMENT` for a null handle or an
/// unknown action, or `OYNA_ERROR_NOT_CONNECTED` before the handshake.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_pointer(
    session: *mut OynaSession,
    x: u16,
    y: u16,
    buttons: u8,
    action: u8,
    scroll_x: i16,
    scroll_y: i16,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_pointer: session is required",
        );
    };
    let Some(action) = MouseAction::from_wire(action) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_pointer: unknown action",
        );
    };
    let (x, y) = if action == MouseAction::Relative {
        (x, y)
    } else {
        session.inner.pointer_position(x, y)
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.send_pointer(PointerEvent {
        x,
        y,
        buttons,
        action,
        scroll_x,
        scroll_y,
    });
    OYNA_OK
}

/// Send a key press or release with an X11 keysym.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_key(
    session: *mut OynaSession,
    down: i32,
    keysym: u32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_key: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.send_key(down != 0, keysym);
    OYNA_OK
}

/// Send a multi-touch contact event (Phase 2 D5).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_touch(
    session: *mut OynaSession,
    touch_id: u32,
    x: u16,
    y: u16,
    action: u8,
    pressure: u16,
    major_axis: u16,
    minor_axis: u16,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_touch: session is required",
        );
    };
    let (x, y) = session.inner.pointer_position(x, y);
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.send_touch(&oyna_protocol::TouchEvent {
        touch_id,
        x,
        y,
        action,
        pressure,
        major_axis,
        minor_axis,
    });
    OYNA_OK
}

/// The wire value of a session mode, for a callback.
const fn mode_i32(mode: SessionMode) -> i32 {
    match mode {
        SessionMode::Desk => OYNA_MODE_DESK,
        SessionMode::Game => OYNA_MODE_GAME,
    }
}

/// The wire value of a mode source, for a callback.
const fn mode_source_i32(source: ModeSource) -> i32 {
    match source {
        ModeSource::Manual => OYNA_MODE_SOURCE_MANUAL,
        ModeSource::ControllerConnected => OYNA_MODE_SOURCE_CONTROLLER,
        ModeSource::HostFullscreen => OYNA_MODE_SOURCE_FULLSCREEN,
        ModeSource::Auto => OYNA_MODE_SOURCE_AUTO,
    }
}

/// The mode a wire value names, or `None` for a value this build does not know.
const fn mode_from_i32(mode: i32) -> Option<SessionMode> {
    match mode {
        OYNA_MODE_DESK => Some(SessionMode::Desk),
        OYNA_MODE_GAME => Some(SessionMode::Game),
        _ => None,
    }
}

/// The pad kind a wire value names, or `None` for a value this build does not
/// know.
const fn pad_kind_from_u8(kind: u8) -> Option<PadKind> {
    match kind {
        0 => Some(PadKind::Xbox),
        1 => Some(PadKind::PlayStation),
        2 => Some(PadKind::Switch),
        3 => Some(PadKind::Generic),
        4 => Some(PadKind::Touch),
        _ => None,
    }
}

/// How many pads the host accepts, or `0` when it injects none.
///
/// A shell reads this once per session to decide whether to show its controller
/// UI at all: a host without the `gamepad` capability would drop every pad.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_max_pads` must be null or writable for one `u8`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_pad_capability(
    session: *const OynaSession,
    out_max_pads: *mut u8,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_pad_capability: session is required",
        );
    };
    if out_max_pads.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_pad_capability: out_max_pads is required",
        );
    }
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    let max_pads = handle.gamepad_capability().map_or(0, |pad| pad.max_pads);
    // SAFETY: checked non-null above; the caller owns the storage.
    unsafe { out_max_pads.write(max_pads) };
    OYNA_OK
}

/// Attaches a pad the person is holding (Phase 3 plan 03).
///
/// `pad` is this viewer's own index, 0-7; the host maps it to a player slot.
/// `name` is NUL-terminated UTF-8 and is truncated to the wire limit. Snapshots
/// follow through [`oyna_session_update_pad`]; the library sends one on every
/// change and repeats it every 50 ms so a lost release heals.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `name` must be null or a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_attach_pad(
    session: *mut OynaSession,
    pad: u8,
    kind: u8,
    name: *const c_char,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_attach_pad: session is required",
        );
    };
    let Some(kind) = pad_kind_from_u8(kind) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_attach_pad: unknown pad kind",
        );
    };
    // SAFETY: the caller promises a NUL-terminated string or null.
    let name = match unsafe { read_string(name, MAX_PAD_NAME_BYTES, "name") } {
        Ok(name) => name,
        Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    if handle.attach_pad(pad, kind, &name) {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_attach_pad: the pad index is taken or out of range",
        )
    }
}

/// Applies one complete pad snapshot (Phase 3 plan 03).
///
/// Sticks are `-32768..=32767` with up positive, triggers `0..=65535`, and
/// `buttons` is the protocol's bit layout. A snapshot for a pad that was never
/// attached is refused rather than sent.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_update_pad(
    session: *mut OynaSession,
    pad: u8,
    buttons: u32,
    left_trigger: u16,
    right_trigger: u16,
    left_stick_x: i16,
    left_stick_y: i16,
    right_stick_x: i16,
    right_stick_y: i16,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_update_pad: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    let state = GamepadState {
        pad,
        buttons,
        left_trigger,
        right_trigger,
        left_stick_x,
        left_stick_y,
        right_stick_x,
        right_stick_y,
    };
    if handle.update_pad(state) {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_update_pad: the pad is not attached",
        )
    }
}

/// Applies one raw controller report (Phase 3 plan 05 M1).
///
/// The shell normalises its own API to this shape — sticks to `-1..=1` with Y
/// up, triggers to `0..=1`, buttons into the protocol's bit layout — and the DLL
/// applies the shared rules: the radial deadzone, the trigger threshold, the
/// Nintendo A/B swap and the gyro contribution. That is why every platform
/// feels the same: the mapping lives in one place, not four.
///
/// A snapshot for a pad that was never attached is refused rather than sent.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_update_pad_raw(
    session: *mut OynaSession,
    pad: u8,
    kind: u8,
    buttons: u32,
    left_trigger: f32,
    right_trigger: f32,
    left_stick_x: f32,
    left_stick_y: f32,
    right_stick_x: f32,
    right_stick_y: f32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_update_pad_raw: session is required",
        );
    };
    let Some(kind) = pad_kind_from_u8(kind) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_update_pad_raw: unknown pad kind",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    let raw = oyna_viewer::RawPad {
        pad,
        kind,
        buttons,
        left_trigger,
        right_trigger,
        left_stick: (left_stick_x, left_stick_y),
        right_stick: (right_stick_x, right_stick_y),
    };
    if handle.update_pad_raw(&raw) {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_update_pad_raw: the pad is not attached",
        )
    }
}

/// Detaches a pad, and stops its motors (Phase 3 plan 03).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_detach_pad(session: *mut OynaSession, pad: u8) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_detach_pad: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    if handle.detach_pad(pad) {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_detach_pad: the pad is not attached",
        )
    }
}

/// Sends pointer-locked motion as a signed delta (Phase 3 plans 03 and 07).
///
/// The library owns the running total, not the shell: the total has to advance
/// where the event is accepted, so a full input queue loses no motion. A shell
/// that kept its own total would apply the same motion twice the moment the two
/// disagreed.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_relative(
    session: *mut OynaSession,
    dx: i16,
    dy: i16,
    buttons: u8,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_relative: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.send_pointer(PointerEvent::relative(dx, dy, buttons));
    OYNA_OK
}

/// Sets the pointer sensitivity for pointer-locked motion (Phase 3 plan 07).
///
/// A multiplier on every relative report, clamped to 0.1..=10.0. The sub-pixel
/// remainder is carried, so a slow drag at a sensitivity below 1.0 still moves
/// the cursor. It survives a resume.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_set_pointer_sensitivity(
    session: *mut OynaSession,
    sensitivity: f32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_pointer_sensitivity: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.set_pointer_sensitivity(sensitivity);
    OYNA_OK
}

/// The pointer sensitivity in force, or `1.0` before a session connects.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_sensitivity` must be null or writable for one `float`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_pointer_sensitivity(
    session: *const OynaSession,
    out_sensitivity: *mut f32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_pointer_sensitivity: session is required",
        );
    };
    if out_sensitivity.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_pointer_sensitivity: out_sensitivity is required",
        );
    }
    let handle = session.inner.lock_handle();
    let sensitivity = handle
        .as_ref()
        .map_or(1.0, oyna_viewer::SessionHandle::pointer_sensitivity);
    // SAFETY: checked non-null above; the caller owns the storage.
    unsafe { out_sensitivity.write(sensitivity) };
    OYNA_OK
}

/// Whether the host offers Desk/Game session mode (Phase 3 plan 02).
///
/// Returns `1` when it does and `0` when it does not; a shell that sees `0`
/// hides the switch and never calls [`oyna_session_set_mode`].
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_game_capability(session: *const OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return 0;
    };
    let handle = session.inner.lock_handle();
    handle
        .as_ref()
        .is_some_and(|handle| handle.game_capability().is_some())
        .into()
}

/// The session mode the host confirmed, and whether a person pinned it.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_mode` and `out_pinned` must be null or writable for one `int32_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_mode(
    session: *const OynaSession,
    out_mode: *mut i32,
    out_pinned: *mut i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_mode: session is required",
        );
    };
    if out_mode.is_null() || out_pinned.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_mode: out_mode and out_pinned are required",
        );
    }
    let handle = session.inner.lock_handle();
    let (mode, pinned) = handle.as_ref().map_or((OYNA_MODE_DESK, 0), |handle| {
        (mode_i32(handle.mode()), i32::from(handle.mode_pinned()))
    });
    // SAFETY: checked non-null above; the caller owns the storage.
    unsafe {
        out_mode.write(mode);
        out_pinned.write(pinned);
    }
    OYNA_OK
}

/// Whether the host's game currently has the mouse (Phase 3 plan 07 M6).
///
/// Returns `1` when the host's cursor is hidden *and* confined, `0` when it is
/// not, and `-1` before the session has finished connecting. A shell reads this
/// once after `STREAMING` so its first click uses the same rule as the change
/// callback; the callback only fires when the state changes.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_cursor_captured(session: *const OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return -1;
    };
    let handle = session.inner.lock_handle();
    handle
        .as_ref()
        .map_or(-1, |handle| i32::from(handle.cursor_captured()))
}

/// Asks the host for a mode, as a person's choice (Phase 3 plan 02).
///
/// This pins the mode for the session: automatic sources are recorded but
/// ignored until [`oyna_session_clear_mode_pin`]. The shell's settings move when
/// the host confirms, through the `on_mode` callback.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_set_mode(session: *mut OynaSession, mode: i32) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_mode: session is required",
        );
    };
    let Some(mode) = mode_from_i32(mode) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_mode: unknown mode",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    if handle.set_mode(mode) {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "the host does not offer game mode, or the request changed nothing",
        )
    }
}

/// Hands the mode back to the automatic sources ("Auto", Phase 3 plan 02).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_clear_mode_pin(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_clear_mode_pin: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    if handle.clear_mode_pin() {
        OYNA_OK
    } else {
        fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "nothing was pinned, or the host does not offer game mode",
        )
    }
}

/// The shared auto-relative rule every shell uses (Phase 3 plan 07 M6).
///
/// `captured` is non-zero while the host's game has hidden and confined the
/// cursor; `mode` is `OYNA_MODE_DESK` or `OYNA_MODE_GAME`; `manual` is `1` for
/// "the person turned relative mouse on", `0` for "off", and `-1` when the
/// person has not touched it.
///
/// Returns `1` when the pointer should be locked and `0` when it should not.
/// The rule itself is [`oyna_viewer::auto_relative`], so WinUI, Mac, iPad and
/// Android cannot disagree about it. An unknown mode is treated as desk mode,
/// which never locks on its own.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_auto_relative(captured: i32, mode: i32, manual: i32) -> i32 {
    let mode = mode_from_i32(mode).unwrap_or(SessionMode::Desk);
    let manual = match manual {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    };
    i32::from(oyna_viewer::auto_relative(captured != 0, mode, manual))
}

/// Send a stylus/pen contact event (Phase 2 D5).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_pen(
    session: *mut OynaSession,
    x: u16,
    y: u16,
    pressure: u16,
    tilt_x: i8,
    tilt_y: i8,
    buttons: u8,
    action: u8,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_pen: session is required",
        );
    };
    let (x, y) = session.inner.pointer_position(x, y);
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.send_pen(&oyna_protocol::PenEvent {
        x,
        y,
        pressure,
        tilt_x,
        tilt_y,
        buttons,
        action,
    });
    OYNA_OK
}

/// Ask the host for an IDR without changing anything else.
///
/// A presenter calls this after a decoder reset: a decoder that lost its
/// reference frame shows nothing until an IDR arrives, and the host's periodic
/// keyframe is up to ten seconds away.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_request_keyframe(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_request_keyframe: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.request_keyframe();
    OYNA_OK
}

/// Replace the host's clipboard.
///
/// # Safety
///
/// `session` must be null or live; `text` must be a NUL-terminated UTF-8
/// string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_clipboard(
    session: *mut OynaSession,
    text: *const c_char,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_clipboard: session is required",
        );
    };
    // SAFETY: `text` is null or a NUL-terminated string per the contract.
    let text = match unsafe { read_string(text, MAX_CLIPBOARD_BYTES, "text") } {
        Ok(value) => value,
        Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    match handle.send_clipboard(&text) {
        Ok(()) => {
            session.inner.pictures.forget();
            OYNA_OK
        }
        Err(error) => fail_message(OYNA_ERROR_INVALID_ARGUMENT, &error.to_string()),
    }
}

/// Replace the host's clipboard with the picture on this PC's clipboard.
///
/// Returns right away; the picture is read, and made smaller if it must be, on
/// a thread of the DLL's own. Nothing happens when the clipboard holds no
/// picture, still holds the one that was exchanged last, or the host takes only
/// text ([`OYNA_ERROR_NOT_AVAILABLE`] then).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_clipboard_picture(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_clipboard_picture: session is required",
        );
    };
    let offered = session
        .inner
        .lock_handle()
        .as_ref()
        .map(SessionHandle::clipboard_pictures_offered);
    match offered {
        None => fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        ),
        Some(false) => fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "the host's clipboard takes only text",
        ),
        Some(true) => {
            clipboard_pictures::send(&session.inner);
            OYNA_OK
        }
    }
}

/// Ask the host to send its clipboard. Text arrives through `on_clipboard`; a
/// picture goes straight to this PC's clipboard, then `on_clipboard_picture`.
/// A picture this PC already has does not come again.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_request_clipboard(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_request_clipboard: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    session.inner.pictures.want();
    handle.refresh_clipboard();
    OYNA_OK
}

/// Offer local files to the host (plan 06 M5).
///
/// One transfer at a time, which is what the viewer engine allows. Progress is
/// read with [`oyna_session_file_progress`]; [`oyna_session_file_detail`] gives
/// the final line to show. The paths are UTF-8 and must be absolute.
///
/// Returns `OYNA_OK`, `OYNA_ERROR_INVALID_ARGUMENT` for a bad path or an empty
/// list, `OYNA_ERROR_NOT_CONNECTED` before the session is up, and
/// `OYNA_ERROR_NOT_AVAILABLE` when the host does not take files from this
/// device or a transfer is already running.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
/// `paths` must point to `count` NUL-terminated UTF-8 strings that stay valid
/// for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_send_files(
    session: *mut OynaSession,
    paths: *const *const c_char,
    count: usize,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_files: session is required",
        );
    };
    if count == 0 {
        return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "no files were given");
    }
    if count > MAX_FILES_PER_DROP {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            &format!("at most {MAX_FILES_PER_DROP} files can be sent at once"),
        );
    }
    if paths.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_send_files: paths is required",
        );
    }
    // SAFETY: the caller guarantees `count` valid pointers for this call.
    let pointers = unsafe { std::slice::from_raw_parts(paths, count) };
    let mut decoded = Vec::with_capacity(count);
    for (index, pointer) in pointers.iter().enumerate() {
        // SAFETY: each pointer comes from the caller's array and is a
        // NUL-terminated UTF-8 string, as the function contract requires.
        match unsafe {
            read_string(
                *pointer,
                MAX_FILE_PATH_BYTES,
                &format!("file path {}", index + 1),
            )
        } {
            Ok(value) => decoded.push(PathBuf::from(value)),
            Err(message) => return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message),
        }
    }

    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    let mut files = session.inner.lock_files();
    if let Some(existing) = files.as_ref()
        && existing.progress().state != TransferState::Finished
    {
        return fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "another file transfer is already running",
        );
    }
    // Starting a transfer spawns its writer on the viewer's runtime. The C#
    // caller runs on the UI thread, which is not inside that runtime, so enter
    // it here; without this the spawn panics and takes the process down.
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(message) => return fail_message(OYNA_ERROR_INTERNAL, message),
    };
    let _entered = runtime.enter();
    match handle.send_files(decoded, Arc::new(SilentFileListener)) {
        Ok(transfer) => {
            *files = Some(transfer);
            *session.inner.lock_file_detail() = None;
            OYNA_OK
        }
        Err(error) => {
            let code = match &error {
                ViewerError::FileTransfer {
                    reason:
                        FileTransferError::NotPermitted
                        | FileTransferError::Unknown
                        | FileTransferError::Busy,
                } => OYNA_ERROR_NOT_AVAILABLE,
                _ => OYNA_ERROR_INVALID_ARGUMENT,
            };
            fail_message(code, &error.to_string())
        }
    }
}

/// Read the running transfer's progress.
///
/// Returns `1` while a transfer is running, `2` once it finished, and `0` when
/// the session has never sent files. `out_progress` is always written (with
/// `state = 3` for "no transfer").
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_progress` must be null or writable for one [`OynaFileProgress`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_file_progress(
    session: *const OynaSession,
    out_progress: *mut OynaFileProgress,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_file_progress: session is required",
        );
        return -1;
    };
    if out_progress.is_null() {
        fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_file_progress: out_progress is required",
        );
        return -1;
    }

    let files = session.inner.lock_files();
    let Some(transfer) = files.as_ref() else {
        // SAFETY: checked non-null above.
        unsafe {
            out_progress.write(OynaFileProgress {
                state: 3,
                ..OynaFileProgress::default()
            });
        }
        return 0;
    };
    let snapshot = transfer.progress();
    // SAFETY: checked non-null above.
    unsafe {
        out_progress.write(OynaFileProgress {
            transfer_id: snapshot.transfer_id,
            state: file_state_code(snapshot.state),
            outcome: outcome_code(snapshot.outcome.as_ref()),
            files: u32::try_from(snapshot.files.len()).unwrap_or(u32::MAX),
            total_bytes: snapshot.total_bytes,
            sent_bytes: snapshot.sent_bytes,
            written_bytes: snapshot.written_bytes,
        });
    }
    if snapshot.state != TransferState::Finished {
        return 1;
    }
    if let Some(outcome) = snapshot.outcome.as_ref() {
        let mut detail = session.inner.lock_file_detail();
        if detail.is_none() {
            *detail = Some(c_string(&describe_outcome(outcome)));
        }
    }
    2
}

/// The finished transfer's human-readable line ("Sent 2 files", an error, …).
///
/// The pointer is valid until the next transfer starts or the session is
/// freed; null when no transfer has finished.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_file_detail(session: *const OynaSession) -> *const c_char {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return ptr::null();
    };
    let detail = session.inner.lock_file_detail();
    detail.as_ref().map_or(ptr::null(), |value| value.as_ptr())
}

/// Stop the running transfer. The host deletes its partial file.
///
/// Returns `OYNA_OK`, or `OYNA_ERROR_NOT_AVAILABLE` when nothing is running.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_cancel_files(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_cancel_files: session is required",
        );
    };
    let files = session.inner.lock_files();
    let Some(transfer) = files.as_ref() else {
        return fail_message(OYNA_ERROR_NOT_AVAILABLE, "no file transfer is running");
    };
    if transfer.progress().state == TransferState::Finished {
        return fail_message(
            OYNA_ERROR_NOT_AVAILABLE,
            "the file transfer already finished",
        );
    }
    transfer.cancel();
    OYNA_OK
}

/// Progress is polled, so the engine's listener is intentionally empty.
struct SilentFileListener;

impl FileTransferListener for SilentFileListener {}

const fn file_state_code(state: TransferState) -> i32 {
    match state {
        TransferState::Offering => 0,
        TransferState::Sending => 1,
        TransferState::Finished => 2,
    }
}

fn outcome_code(outcome: Option<&TransferOutcome>) -> i32 {
    match outcome {
        Some(TransferOutcome::Complete { .. }) => 1,
        Some(TransferOutcome::Cancelled) => 2,
        Some(TransferOutcome::HostCancelled { .. }) => 3,
        Some(TransferOutcome::Disconnected) => 4,
        // `TransferOutcome` is non-exhaustive: `Failed` and any future kind are
        // still a failure to the shell.
        Some(_) => 5,
        None => 0,
    }
}

fn describe_outcome(outcome: &TransferOutcome) -> String {
    match outcome {
        TransferOutcome::Complete { saved } => {
            let noun = if *saved == 1 { "file" } else { "files" };
            format!("Sent {saved} {noun}")
        }
        TransferOutcome::Cancelled => "Cancelled".to_owned(),
        TransferOutcome::HostCancelled { reason } => reason.to_string(),
        TransferOutcome::Disconnected => "The session closed".to_owned(),
        TransferOutcome::Failed { error } => format!("Failed: {error}"),
        // Non-exhaustive: a future outcome still needs a line the person can read.
        other => other.to_string(),
    }
}

/// Turn host audio on or off; `opus` asks for Opus when the host offered it.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_set_audio(
    session: *mut OynaSession,
    enabled: i32,
    opus: i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_audio: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.set_audio(enabled != 0, opus != 0);
    OYNA_OK
}

/// Ask for a new bitrate ceiling in kbps.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_set_bitrate(
    session: *mut OynaSession,
    bitrate_kbps: u32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_bitrate: session is required",
        );
    };
    if bitrate_kbps == 0 || bitrate_kbps > MAX_BITRATE_KBPS {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "bitrate_kbps must be between 1 and 1,000,000",
        );
    }
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.set_bitrate(bitrate_kbps);
    OYNA_OK
}

/// How many displays the host offers to switch between (ABI 15).
///
/// `0` until the host has sent its capabilities. A shell shows a picker only
/// when this is 2 or more.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_display_count(session: *const OynaSession) -> u32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return 0;
    };
    let handle = session.inner.lock_handle();
    handle.as_ref().map_or(0, |handle| {
        u32::try_from(handle.displays().len()).unwrap_or(u32::MAX)
    })
}

/// One of the host's displays (ABI 15): its id for
/// [`oyna_session_select_display`], its size, and its name as NUL-terminated
/// UTF-8 truncated to `name_cap` bytes.
///
/// Returns `OYNA_ERROR_INVALID_ARGUMENT` for a null pointer or an index past
/// [`oyna_session_display_count`].
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`];
/// `out_id`, `out_width` and `out_height` must be writable; `name_buf` must
/// hold `name_cap` writable bytes, with `name_cap` at least 1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_display_at(
    session: *const OynaSession,
    index: u32,
    out_id: *mut u32,
    out_width: *mut u16,
    out_height: *mut u16,
    name_buf: *mut c_char,
    name_cap: usize,
) -> i32 {
    if out_id.is_null()
        || out_width.is_null()
        || out_height.is_null()
        || name_buf.is_null()
        || name_cap == 0
    {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_display_at: output pointers are required",
        );
    }
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_display_at: session is required",
        );
    };
    let displays = session
        .inner
        .lock_handle()
        .as_ref()
        .map_or_default(oyna_viewer::SessionHandle::displays);
    let Some(display) = usize::try_from(index)
        .ok()
        .and_then(|index| displays.get(index))
    else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_display_at: no display at that index",
        );
    };
    // SAFETY: checked non-null above; the caller owns the storage.
    unsafe {
        out_id.write(display.id);
        out_width.write(display.width);
        out_height.write(display.height);
    }
    crate::identity::write_utf8_cstr(&display.name, name_buf, name_cap);
    OYNA_OK
}

/// Send a transient mark in normalized video coordinates.
/// # Safety
/// The session is null or a live session for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_mark(session: *mut OynaSession, kind: u8, point: u32) {
    // SAFETY: pointer lifetime is guaranteed by the caller.
    if let Some(session) = unsafe { session.as_ref() }
        && let Some(handle) = session.inner.lock_handle().as_ref()
    {
        handle.draw_mark(kind, point);
    }
}

/// Host-side switch for the non-interactive overlay.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_enable_marks(on: u8) {
    #[cfg(windows)]
    oyna_host_engine::marks::enable_marks(on != 0);
    #[cfg(not(windows))]
    let _ = on;
}

/// Pop a bounded overlay event or zero.
#[unsafe(no_mangle)]
pub extern "C" fn oyna_take_mark() -> u64 {
    #[cfg(windows)]
    {
        oyna_host_engine::marks::take_mark()
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Ask the host to switch to another display.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_select_display(
    session: *mut OynaSession,
    display_id: u32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_select_display: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.select_display(display_id);
    OYNA_OK
}

/// Pause or resume video streaming on this session (Phase 2 D5).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_set_paused(session: *mut OynaSession, paused: i32) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_set_paused: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.set_paused(paused != 0);
    OYNA_OK
}

/// Check whether this session is currently paused.
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
/// `out_paused` must point to a writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_is_paused(
    session: *const OynaSession,
    out_paused: *mut i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_is_paused: session is required",
        );
    };
    if out_paused.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_is_paused: out_paused is required",
        );
    }
    let handle = session.inner.lock_handle();
    let is_paused = handle
        .as_ref()
        .is_some_and(oyna_viewer::SessionHandle::is_paused);
    // SAFETY: caller promises a writable i32 pointer.
    unsafe {
        *out_paused = i32::from(is_paused);
    }
    OYNA_OK
}

/// Whether this session was opened as a speculative pre-connection (Phase 2 D8).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
/// `out_preconnected` must point to a writable `i32`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_is_preconnected(
    session: *const OynaSession,
    out_preconnected: *mut i32,
) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_is_preconnected: session is required",
        );
    };
    if out_preconnected.is_null() {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_is_preconnected: out_preconnected is required",
        );
    }
    let handle = session.inner.lock_handle();
    let is_preconn = handle
        .as_ref()
        .is_some_and(oyna_viewer::SessionHandle::is_preconnected);
    // SAFETY: caller promises a writable i32 pointer.
    unsafe {
        *out_preconnected = i32::from(is_preconn);
    }
    OYNA_OK
}

/// Activate a pre-connected session when the user clicks or taps to open (Phase 2 D8).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_activate(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_activate: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.activate();
    OYNA_OK
}

/// Manually trigger fallback from UDP video to TLS TCP video (Phase 2 D7).
///
/// # Safety
///
/// `session` must be null or a live pointer from [`oyna_session_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_trigger_tcp_fallback(session: *mut OynaSession) -> i32 {
    // SAFETY: non-null or null, per this function's contract.
    let Some(session) = (unsafe { session.as_ref() }) else {
        return fail_message(
            OYNA_ERROR_INVALID_ARGUMENT,
            "oyna_session_trigger_tcp_fallback: session is required",
        );
    };
    let handle = session.inner.lock_handle();
    let Some(handle) = handle.as_ref() else {
        return fail_message(
            OYNA_ERROR_NOT_CONNECTED,
            "the session has not finished connecting",
        );
    };
    handle.trigger_tcp_fallback();
    OYNA_OK
}

/// Speculatively pre-connects to a host on hover while on mains power (Phase 2 D8).
///
/// Returns 1 when queued or an error code for invalid parameters or runtime
/// setup failure. Power checks and the handshake run on the worker.
///
/// # Safety
///
/// `request` must point to a valid readable [`OynaConnectRequest`].
/// `identity` may be null or a valid pointer to [`OynaIdentity`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_pre_connect(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
) -> i32 {
    // SAFETY: caller guarantees request and identity validity or null.
    let parsed = match unsafe { parse_request(request, identity) } {
        Ok(parsed) => parsed,
        Err(message) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message);
        }
    };
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(message) => {
            return fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not create the session runtime: {message}"),
            );
        }
    };
    let viewer = match parsed.identity {
        Some(device) => ViewerRuntime::with_device(device),
        None => ViewerRuntime::new(),
    };
    // Register before returning so even a quick pointer exit cancels the work.
    // The future owns the request and identity. No borrowed C pointers escape.
    let warmup = viewer.pre_connect(&parsed.request);
    runtime.spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Err(error) = warmup.await {
            tracing::debug!(%error, "standby connection unavailable");
        }
    });
    1
}

/// Cancels any active pre-connected standby session (Phase 2 D8).
///
/// # Safety
///
/// Callable from any thread with no argument prerequisites.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_session_cancel_pre_connect() -> i32 {
    ViewerRuntime::new().cancel_pre_connect();
    OYNA_OK
}

/// Bind one presenter to one session.
#[cfg(windows)]
pub(crate) fn bind_presenter(presenter: usize, session: usize) {
    PRESENTER_SESSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(presenter, session);
}

/// Forget a presenter before its handle is freed.
#[cfg(windows)]
pub(crate) fn unbind_presenter(presenter: usize) {
    PRESENTER_SESSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&presenter);
}

/// Install the presenter's input trampolines once, before the first window.
#[cfg(windows)]
pub(crate) fn install_presenter_callbacks() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        oyna_win_presenter::set_input_callbacks(
            Some(presenter_pointer),
            Some(presenter_key),
            Some(presenter_relative_released),
        );
    });
}

#[cfg(windows)]
fn bound_session(owner: *mut c_void) -> *mut OynaSession {
    PRESENTER_SESSIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&owner.addr())
        .copied()
        .unwrap_or(0) as *mut OynaSession
}

/// The presenter reports pointer events in stream pixels; this forwards them
/// to the session bound to that presenter.
#[cfg(windows)]
extern "C" fn presenter_pointer(
    owner: *mut c_void,
    action: i32,
    x: i32,
    y: i32,
    buttons: i32,
    wheel: i32,
) {
    if !(0..=4).contains(&action) {
        return;
    }
    let session = bound_session(owner);
    if session.is_null() {
        return;
    }
    let (x, y) = if action == 4 {
        // Relative motion: x/y are signed deltas carried in a `u16`.
        (
            u16::from_ne_bytes(i16::try_from(x).unwrap_or(0).to_ne_bytes()),
            u16::from_ne_bytes(i16::try_from(y).unwrap_or(0).to_ne_bytes()),
        )
    } else {
        let max = i32::from(u16::MAX);
        if !(0..=max).contains(&x) || !(0..=max).contains(&y) {
            return;
        }
        (
            u16::try_from(x).unwrap_or_default(),
            u16::try_from(y).unwrap_or_default(),
        )
    };
    let scroll = if action == 3 || action == 4 {
        i16::try_from(wheel.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(0)
    } else {
        0
    };
    let buttons = u8::try_from(buttons.clamp(0, 255)).unwrap_or_default();
    let action = u8::try_from(action).unwrap_or_default();
    // SAFETY: the pointer is bound by `oyna_session_bind_presenter` and
    // cleared by `oyna_session_free`; the shell frees the session after the
    // presenter stops.
    let _ = unsafe { oyna_session_send_pointer(session, x, y, buttons, action, 0, scroll) };
}

/// Keyboard events already carry an X11 keysym from the presenter's Win32
/// translation table.
#[cfg(windows)]
extern "C" fn presenter_key(owner: *mut c_void, down: i32, keysym: u32) {
    let session = bound_session(owner);
    if session.is_null() {
        return;
    }
    // SAFETY: as in `presenter_pointer`.
    let _ = unsafe { oyna_session_send_key(session, down, keysym) };
}

/// Pointer lock was released (Esc, focus loss). The Tauri shell uses this to
/// restore its cursor UI; the WinUI shell has nothing to do.
#[cfg(windows)]
extern "C" fn presenter_relative_released(owner: *mut c_void) {
    tracing::debug!(presenter = owner.addr(), "presenter released pointer lock");
}

/// # Safety
///
/// `request` must be null or readable; `identity` null or live.
pub(crate) unsafe fn parse_request(
    request: *const OynaConnectRequest,
    identity: *const OynaIdentity,
) -> Result<ParsedConnect, String> {
    // SAFETY: `request` is null or readable per this function's contract.
    let Some(request) = (unsafe { request.as_ref() }) else {
        return Err("oyna_session_connect: request is required".to_owned());
    };
    // SAFETY: `request.host` is NUL-terminated per this function's contract.
    let host = unsafe { read_string(request.host, MAX_HOST_BYTES, "host") }?;
    let host = host.trim().to_owned();
    if host.is_empty() {
        return Err("host must not be empty".to_owned());
    }
    if host.contains(':') {
        return Err(
            "host must be an IPv4 address or a host name; IPv6 is not supported yet".to_owned(),
        );
    }
    if request.port == 0 {
        return Err("port must not be zero".to_owned());
    }
    if request.width == 0 || request.width > MAX_DIMENSION {
        return Err(format!("width must be 1 to {MAX_DIMENSION}"));
    }
    if request.height == 0 || request.height > MAX_DIMENSION {
        return Err(format!("height must be 1 to {MAX_DIMENSION}"));
    }
    if request.fps == 0 || request.fps > MAX_FPS {
        return Err(format!("fps must be 1 to {MAX_FPS}"));
    }
    if request.bitrate_kbps == 0 || request.bitrate_kbps > MAX_BITRATE_KBPS {
        return Err(format!("bitrate_kbps must be 1 to {MAX_BITRATE_KBPS}"));
    }
    if request.quality > 95 {
        return Err("quality must be 0 to 95".to_owned());
    }

    let device = if identity.is_null() {
        None
    } else {
        // SAFETY: non-null and held open by the caller for the session.
        Some(Arc::clone(&unsafe { &*identity }.runtime))
    };

    let auth = match request.auth {
        OYNA_AUTH_PLAIN => Auth::Plain,
        OYNA_AUTH_DEVICE => {
            if device.is_none() {
                return Err("auth=device needs an open device identity".to_owned());
            }
            Auth::Device
        }
        OYNA_AUTH_ONE_OFF => {
            if device.is_none() {
                return Err("auth=one-off needs an open device identity".to_owned());
            }
            Auth::OneOff
        }
        OYNA_AUTH_PINNED => {
            // SAFETY: `request.pairing_code` is NUL-terminated per the contract.
            let code = unsafe {
                read_string(request.pairing_code, MAX_PAIRING_CODE_BYTES, "pairing_code")
            }?;
            let key = PairingKey::parse(&code).map_err(|error| format!("pairing code: {error}"))?;
            Auth::Pinned(key)
        }
        other => return Err(format!("unknown auth value {other}")),
    };

    let media = match request.transport {
        crate::OYNA_TRANSPORT_TCP => MediaTransport::Tcp,
        OYNA_TRANSPORT_UDP => MediaTransport::Udp,
        other => return Err(format!("unknown transport value {other}")),
    };

    let codec = if request.codec_mask == 0 {
        let codec = Codec::from_wire(request.codec)
            .ok_or_else(|| format!("unknown codec value {}", request.codec))?;
        CodecRequest::Single(codec)
    } else {
        if request.codec_mask & !OYNA_CODEC_MASK_ALL != 0 {
            return Err(format!(
                "codec_mask has unknown bits: {:#04x}",
                request.codec_mask
            ));
        }
        CodecRequest::Offer(CodecSet::from_mask(request.codec_mask))
    };

    let mut connect = ConnectRequest::new(host, request.port);
    connect.auth = auth;
    connect.codec = codec;
    connect.width = request.width;
    connect.height = request.height;
    connect.fps = request.fps;
    connect.bitrate_kbps = request.bitrate_kbps;
    connect.quality = request.quality;
    connect.media = media;

    Ok(ParsedConnect {
        request: connect,
        identity: device,
    })
}

#[cfg(test)]
#[allow(unsafe_code)] // The callbacks under test are `extern "C"`.
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;

    #[test]
    fn hover_returns_before_the_host_answers_and_owns_its_address()
    -> Result<(), Box<dyn std::error::Error>> {
        let _power = oyna_viewer::set_test_battery_override(false);
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let host = c"127.0.0.1".to_owned();
            let request = OynaConnectRequest {
                host: host.as_ptr(),
                pairing_code: ptr::null(),
                port,
                width: 640,
                height: 360,
                fps: 30,
                bitrate_kbps: 4000,
                auth: OYNA_AUTH_PLAIN,
                quality: 0,
                transport: OYNA_TRANSPORT_UDP,
                codec: 0,
                codec_mask: OYNA_CODEC_MASK_ALL,
            };
            // SAFETY: the address lives through the call and plain auth needs no identity.
            let result = unsafe { oyna_session_pre_connect(&raw const request, ptr::null()) };
            drop(host);
            let _ = sent.send(result);
        });
        // The listener deliberately never responds to the hello.
        assert_eq!(received.recv_timeout(Duration::from_secs(2))?, 1);
        let runtime = runtime()?;
        runtime.block_on(async {
            let server = tokio::net::TcpListener::from_std(listener)?;
            let (_socket, _) =
                tokio::time::timeout(Duration::from_secs(2), server.accept()).await??;
            // SAFETY: cancellation accepts no arguments and can run on any thread.
            assert_eq!(unsafe { oyna_session_cancel_pre_connect() }, OYNA_OK);
            Ok(())
        })
    }

    /// What the test callback saw. Only the one test below uses it, so the
    /// tests running in parallel cannot race on it.
    static SEEN: AtomicI32 = AtomicI32::new(-1);

    unsafe extern "C" fn record_cursor(_user_data: *mut c_void, captured: i32) {
        SEEN.store(captured, Ordering::SeqCst);
    }

    fn inner() -> SessionInner {
        inner_with(Some(record_cursor))
    }

    fn inner_with(on_cursor_captured: OynaCursorCapturedCallback) -> SessionInner {
        SessionInner {
            state: AtomicI32::new(OYNA_STATE_CONNECTING),
            cancelled: AtomicBool::new(false),
            freed: AtomicBool::new(false),
            in_flight: AtomicUsize::new(0),
            handle: Mutex::new(None),
            info: Mutex::new(None),
            files: Mutex::new(None),
            file_detail: Mutex::new(None),
            pictures: SharedPictures::default(),
            events: SessionEvents {
                on_state: None,
                on_info: None,
                on_video: None,
                on_audio: None,
                on_clipboard: None,
                on_notice: None,
                on_rumble: None,
                on_mode: None,
                on_cursor_captured,
                on_clipboard_picture: None,
                user_data: 0,
            },
        }
    }

    #[test]
    fn a_cursor_change_reaches_the_shell_callback() {
        SEEN.store(-1, Ordering::SeqCst);
        let inner = Arc::new(inner());
        let sink = FfiSink {
            inner: Arc::clone(&inner),
        };
        sink.on_cursor_captured(true);
        assert_eq!(SEEN.load(Ordering::SeqCst), 1);
        sink.on_cursor_captured(false);
        assert_eq!(SEEN.load(Ordering::SeqCst), 0);

        // A session that has been disconnected must not call into the shell:
        // the C# side frees its user_data after the final state callback.
        inner.cancelled.store(true, Ordering::Release);
        SEEN.store(7, Ordering::SeqCst);
        sink.on_cursor_captured(true);
        assert_eq!(SEEN.load(Ordering::SeqCst), 7);
    }

    /// Set while the slow callback below runs; only its test uses them.
    static SLOW_STARTED: AtomicBool = AtomicBool::new(false);
    static SLOW_DONE: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn slow_cursor(_user_data: *mut c_void, _captured: i32) {
        SLOW_STARTED.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        SLOW_DONE.store(true, Ordering::SeqCst);
    }

    #[test]
    fn free_waits_for_a_running_callback_and_starts_no_more() {
        // The Windows app frees its window handle straight after free. A
        // callback still running then, or the final CLOSED arriving later,
        // crashed the app when a session window was closed.
        let inner = Arc::new(inner_with(Some(slow_cursor)));
        let sink = FfiSink {
            inner: Arc::clone(&inner),
        };
        let running = std::thread::spawn(move || sink.on_cursor_captured(true));
        while !SLOW_STARTED.load(Ordering::SeqCst) {
            std::thread::yield_now();
        }
        inner.shut_callbacks();
        assert!(
            SLOW_DONE.load(Ordering::SeqCst),
            "free returned before the running callback did"
        );
        running.join().expect("callback thread");

        SLOW_DONE.store(false, Ordering::SeqCst);
        inner.emit_state(OYNA_STATE_CLOSED, None);
        FfiSink {
            inner: Arc::clone(&inner),
        }
        .on_cursor_captured(false);
        assert!(
            !SLOW_DONE.load(Ordering::SeqCst),
            "a callback ran after free"
        );
        assert_eq!(inner.in_flight.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_auto_relative_rule_is_the_viewers_rule() {
        for captured in [false, true] {
            for mode in [SessionMode::Desk, SessionMode::Game] {
                for manual in [None, Some(false), Some(true)] {
                    let expected = oyna_viewer::auto_relative(captured, mode, manual);
                    let mode = mode_i32(mode);
                    let manual = match manual {
                        Some(true) => 1,
                        Some(false) => 0,
                        None => -1,
                    };
                    assert_eq!(
                        oyna_auto_relative(i32::from(captured), mode, manual),
                        i32::from(expected),
                        "captured={captured} mode={mode} manual={manual}"
                    );
                }
            }
        }
    }

    #[test]
    fn an_unknown_mode_or_manual_value_keeps_the_desk_default() {
        assert_eq!(oyna_auto_relative(1, 99, -1), 0, "unknown mode is desk");
        assert_eq!(
            oyna_auto_relative(1, OYNA_MODE_GAME, 7),
            1,
            "an unknown manual value means auto, not off"
        );
        assert_eq!(
            oyna_auto_relative(0, OYNA_MODE_GAME, 1),
            1,
            "a manual on still wins when the game gave the mouse back"
        );
    }
}
