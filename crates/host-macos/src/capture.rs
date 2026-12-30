//! ScreenCaptureKit capture and the VideoToolbox encoder behind one handle.
//!
//! The engine sees one `DisplaySource`; behind it a capture thread owns every
//! Objective-C object (they are not `Send`), ScreenCaptureKit delivers frames on
//! its own serial queue straight into VideoToolbox, and only encoded Annex-B
//! bytes cross back into the engine through [`FrameSink`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dispatch2::{DispatchQoS, DispatchQueue, DispatchTime, GlobalQueueIdentifier};
use oyna_host_engine::{
    CaptureConfig, CaptureHandle, CaptureTarget, DisplayInfo, DisplaySource, FrameSink,
};
use oyna_transport::codec::{Codec, CodecSet};

mod standby;
use standby::Standby;

use crate::annexb::WireCodec;
use crate::displays;
use crate::encoder::{
    DEFAULT_QUALITY_FACTOR, Encoder, OpeningRecovery, QUALITY_MAX_FPS, constant_quality_for,
};
use crate::sys;
use crate::timeline::MediaTimeline;

/// How long the capture thread waits between `CaptureConfig::stop` polls.
const STOP_POLL: Duration = Duration::from_millis(50);

/// Process-wide capture counters.
///
/// The engine does not read these; the `--selftest` path prints them.
#[derive(Debug, Default)]
pub struct CaptureStats {
    /// Complete frames handed to the encoder.
    pub captured: AtomicU64,
    /// Frames whose content differed from the previous one (plan 07 M2).
    pub motion_frames: AtomicU64,
    /// Frames dropped because their content hash matched the last one.
    pub unchanged: AtomicU64,
    /// Stream errors reported by ScreenCaptureKit.
    pub stream_errors: AtomicU64,
}

/// Displays and the VideoToolbox encoder on this Mac.
#[derive(Debug)]
pub struct MacDisplaySource {
    stats: Arc<CaptureStats>,
    codecs: OnceLock<CodecSet>,
    /// At most one metadata lookup, never pixels or a running stream.
    pending: Arc<Mutex<Option<PendingDisplay>>>,
    /// Only fresh, unbound encoders for a rapid reconnect.
    standby: Arc<Standby>,
    show_cursor: bool,
    quality_factor: f64,
    /// Whether a viewer may switch the display's refresh rate (plan 09-M5).
    match_refresh: bool,
    /// Where the first encoded frame's PTS is published for the audio thread.
    /// A standalone source (the self test) owns a private one.
    timeline: Arc<MediaTimeline>,
    /// While set, capture frames are dropped before the encoder: the viewer
    /// keeps the last frame it received and the encoder does no work.
    pause: Option<Arc<AtomicBool>>,
}

#[derive(Debug)]
struct PendingDisplay {
    id: u32,
    started: Instant,
    request: sys::ContentRequest,
    greeting_pixels: Option<(u32, u32)>,
    early: bool,
    standby: bool,
}

impl PendingDisplay {
    fn new(
        id: u32,
        greeting_pixels: Option<(u32, u32)>,
        prepare: impl FnOnce() -> Option<sys::ContentRequest>,
    ) -> Self {
        let started = Instant::now();
        let prepared = prepare();
        Self {
            id,
            started,
            standby: prepared.is_some(),
            request: prepared.unwrap_or_else(|| sys::request_content(id)),
            early: greeting_pixels.is_some(),
            greeting_pixels,
        }
    }

    // Only a successful greeting preflight supplies geometry. One ACK may
    // consume it, and only if the live display still matches. The content
    // request remains available for open(), which checks its own deadline.
    fn take_geometry(&mut self, id: u32, current: (u32, u32)) -> Option<DisplayInfo> {
        if !can_adopt_display(self.id, id, self.started.elapsed())
            || self.greeting_pixels.take()? != current
        {
            return None;
        }
        Some(DisplayInfo {
            index: 0,
            width: current.0,
            height: current.1,
        })
    }
}

const DISPLAY_LOOKUP_TTL: Duration = Duration::from_millis(250);

fn expire_display(slot: &Mutex<Option<PendingDisplay>>, started: Instant) {
    if let Ok(mut pending) = slot.lock() {
        pending.take_if(|entry| entry.early && entry.started == started);
    }
}

fn can_adopt_display(requested: u32, current: u32, age: Duration) -> bool {
    requested == current && age < DISPLAY_LOOKUP_TTL
}

impl Default for MacDisplaySource {
    fn default() -> Self {
        Self {
            stats: Arc::new(CaptureStats::default()),
            codecs: OnceLock::new(),
            pending: Arc::default(),
            standby: Arc::default(),
            // The Swift CLI streams the cursor unless `--no-cursor` is given.
            show_cursor: true,
            quality_factor: DEFAULT_QUALITY_FACTOR,
            match_refresh: true,
            timeline: MediaTimeline::new(),
            pause: None,
        }
    }
}

impl MacDisplaySource {
    /// A source with default settings and process-wide counters.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Streams the pointer, or leaves it out of the captured frame.
    #[must_use]
    pub fn with_show_cursor(mut self, show_cursor: bool) -> Self {
        self.show_cursor = show_cursor;
        self
    }

    /// Constant-quality factor, clamped to VideoToolbox's 0.5-0.95 range.
    #[must_use]
    pub fn with_quality_factor(mut self, quality_factor: f64) -> Self {
        self.quality_factor = quality_factor;
        self
    }

    /// Whether a viewer may switch this display's refresh rate (`--match-refresh`).
    #[must_use]
    pub fn with_match_refresh(mut self, match_refresh: bool) -> Self {
        self.match_refresh = match_refresh;
        self
    }

    /// Publishes this stream's timeline, so audio can be scheduled on it.
    #[must_use]
    pub fn with_timeline(mut self, timeline: Arc<MediaTimeline>) -> Self {
        self.timeline = timeline;
        self
    }

    /// Drops captured frames while `pause` is set (the menu bar's Pause).
    #[must_use]
    pub fn with_pause(mut self, pause: Option<Arc<AtomicBool>>) -> Self {
        self.pause = pause;
        self
    }

    /// The counters this source's capture sessions update.
    #[must_use]
    pub fn stats(&self) -> Arc<CaptureStats> {
        Arc::clone(&self.stats)
    }
}

impl DisplaySource for MacDisplaySource {
    fn display_name(&self) -> &'static str {
        // The viewer's picker shows this; the engine used to send the Windows
        // wording, which read as a bug on a Mac.
        "This Mac's display"
    }

    fn codecs(&self) -> CodecSet {
        *self.codecs.get_or_init(|| {
            let (h264, hevc) = sys::hardware_codecs();
            let mut set = CodecSet::EMPTY;
            if h264 {
                set = set.with(Codec::H264);
            }
            if hevc {
                set = set.with(Codec::Hevc);
            }
            tracing::info!(
                h264,
                hevc,
                advertised = %set.txt_list(),
                "VideoToolbox hardware encoders"
            );
            set
        })
    }

    fn prepare_display(&self, index: usize) {
        if index != 0 {
            return;
        }
        let Some(id) = sys::main_display_id() else {
            return;
        };
        let Some(pixels) = sys::main_display_pixels() else {
            return;
        };
        // The menu bar host supplies a pause flag and owns private windows.
        let early = PendingDisplay::new(id, Some(pixels), || {
            self.standby.take_display(id, pixels, self.pause.is_some())
        });
        let started = early.started;
        if let Ok(mut slot) = self.pending.lock() {
            *slot = Some(early);
        }
        // A disconnected viewer or an audio-only greeting may never call
        // display(). Don't retain a content listing for the life of the host.
        let weak = Arc::downgrade(&self.pending);
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInitiated,
        ));
        let when = DispatchTime::try_from(DISPLAY_LOOKUP_TTL).unwrap_or(DispatchTime::NOW);
        if queue
            .after(when, move || {
                if let Some(slot) = weak.upgrade() {
                    expire_display(&slot, started);
                }
            })
            .is_err()
        {
            expire_display(&self.pending, started);
        }
    }

    fn display(&self, index: usize) -> Result<DisplayInfo, String> {
        let pending = if index == 0
            && let Some(id) = sys::main_display_id()
        {
            if let Some(size) = sys::current_main_pixels(id)
                && let Ok(mut slot) = self.pending.lock()
                && let Some(info) = slot
                    .as_mut()
                    .and_then(|entry| entry.take_geometry(id, size))
            {
                return Ok(info);
            }
            // Missing, resized or stale greeting. Overlap fresh content
            // lookup with the normal permission and geometry checks.
            Some(PendingDisplay::new(id, None, || None))
        } else {
            None
        };
        let info = displays::display_info(index)?;
        if let Some(lookup) = pending
            && let Ok(mut slot) = self.pending.lock()
        {
            *slot = Some(lookup);
        }
        Ok(info)
    }

    /// Plan 16 MD2: every ScreenCaptureKit display gets its own pipeline.
    ///
    /// The result uses the *engine* indices [`display_info`] resolves — `0` is
    /// the main display and `n` is ScreenCaptureKit's `n - 1`th — and drops an
    /// entry whose Core Graphics id was already listed, so the main display is
    /// not offered twice under two indices. Indices can therefore have gaps
    /// with several displays; the viewer opens one by id, not by position.
    fn displays(&self) -> Result<Vec<DisplayInfo>, String> {
        Ok(displays::engine_displays(&displays::list()?))
    }

    fn supports_multi_display(&self) -> bool {
        // One `SCStream` and one `VTCompressionSession` per display; each
        // `open` call owns its own thread and teardown. Whether a second
        // display is attached is a separate question the capability offer
        // checks before advertising.
        true
    }

    /// Plan 09-M5 parity with the Swift host's `matchDisplayRefresh`.
    fn match_refresh(&self, index: usize, width: u32, height: u32, fps: u32) -> Option<u32> {
        if !self.match_refresh {
            return None;
        }
        let display_id = displays::display_id(index).ok()?;
        let actual = displays::match_refresh(display_id, width, height, fps);
        if !actual.is_finite() || actual < 1.0 {
            return None;
        }
        u32::try_from(actual.round() as i64).ok()
    }

    fn output_refresh_hz(&self, index: usize) -> Option<u16> {
        displays::output_refresh_hz(index, self.match_refresh)
    }

    fn open(
        &self,
        config: CaptureConfig,
        sink: Arc<dyn FrameSink>,
    ) -> Result<Box<dyn CaptureHandle>, String> {
        let codec = WireCodec::from_wire(config.codec).ok_or_else(|| {
            format!(
                "codec {} is not encodable on macOS (H.264 = 1, HEVC = 2)",
                config.codec
            )
        })?;
        let display_id = displays::display_id(config.display_index)?;
        let pending = self
            .pending
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
            .filter(|entry| {
                config.display_index == 0
                    && can_adopt_display(entry.id, display_id, entry.started.elapsed())
            });
        let (content, lead_us, early, standby) = pending.map_or_else(
            || (sys::request_content(display_id), 0, false, false),
            |entry| {
                (
                    entry.request,
                    entry.started.elapsed().as_micros() as u64,
                    entry.early,
                    entry.standby,
                )
            },
        );
        tracing::info!(lead_us, early, standby, "oyna_display_lookup");
        let session = SessionConfig {
            display_id,
            codec,
            width: even(config.width),
            height: even(config.height),
            fps: config.fps.max(1),
            bitrate_bps: config.bitrate_bps.max(1_000),
            quality: config.encode_quality,
            quality_factor: self.quality_factor,
            show_cursor: self.show_cursor,
        };
        let timeline = Arc::clone(&self.timeline);
        let stream_sink = Arc::clone(&sink);
        let (encoder_tx, encoder_rx) = mpsc::channel();
        let opening = OpeningCapture {
            session,
            content,
            encoder: encoder_rx,
        };

        let shared = Arc::new(SessionShared {
            standby: Arc::clone(&self.standby),
            force_keyframe: Arc::clone(&config.force_keyframe),
            epoch_us: Arc::clone(&config.epoch_us),
            stats: Arc::clone(&self.stats),
            motion_frames: Arc::clone(&config.motion_frames),
            pause: self.pause.clone(),
            ..SessionShared::default()
        });
        let stop = Arc::clone(&config.stop);
        let (ready_tx, ready_rx) = mpsc::channel();
        let (command_tx, command_rx) = mpsc::channel();
        let thread_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("oyna-capture".to_owned())
            .spawn(move || {
                run_capture(
                    opening,
                    config,
                    thread_shared,
                    timeline,
                    stream_sink,
                    &ready_tx,
                    &command_rx,
                );
            })
            .map_err(|error| format!("could not start the capture thread: {error}"))?;

        // The engine already calls open on a blocking worker. Use its wait
        // for WindowServer to open VideoToolbox without spawning another
        // thread. The capture thread owns SCStream throughout.
        let started = Instant::now();
        let warm = shared
            .standby
            .take(session)
            .and_then(|ready| ready.bind(Arc::clone(&sink), Arc::clone(&self.timeline)));
        let standby = warm.is_some();
        let encoder = match warm {
            Some(encoder) => Ok(encoder),
            None => start_encoder(&session, sink, &self.timeline),
        }
        .map(|mut encoder| {
            if session.codec == WireCodec::H264
                && session.constant_quality()
                && session.width <= 1920
                && session.height <= 1080
            {
                encoder.recovery = Some(OpeningRecovery {
                    width: session.width,
                    height: session.height,
                    bitrate_kbps: session.bitrate_bps / 1_000,
                    fps: session.fps,
                    stop: Arc::clone(&stop),
                    pause: shared.pause.clone(),
                });
            }
            Arc::new(encoder)
        });
        if let Ok(encoder) = &encoder {
            tracing::info!(
                prepare_us = started.elapsed().as_micros() as u64,
                standby,
                "oyna_vt_prepare"
            );
            shared.install_opening_encoder(encoder);
        }
        let _ = encoder_tx.send(encoder);

        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(Ok(())) => Ok(Box::new(MacCaptureHandle {
                commands: command_tx,
                force_keyframe: Arc::clone(&shared.force_keyframe),
                stats: Arc::clone(&shared.stats),
                stop,
                thread: Some(handle),
            })),
            Ok(Err(error)) => {
                let _ = handle.join();
                Err(error)
            }
            Err(error) => {
                let _ = command_tx.send(Command::Stop);
                let _ = handle.join();
                Err(format!("capture start: {error}"))
            }
        }
    }
}

/// The geometry and codec one capture session runs at.
#[derive(Debug, Clone, Copy, PartialEq)]
struct SessionConfig {
    display_id: u32,
    codec: WireCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    /// Constant quality was requested. Whether the encoder uses it also
    /// depends on the frame rate: see [`constant_quality_for`].
    quality: bool,
    quality_factor: f64,
    show_cursor: bool,
}

impl SessionConfig {
    /// Whether this session's encoder runs constant-quality rate control.
    fn constant_quality(&self) -> bool {
        constant_quality_for(self.quality, self.fps)
    }
}

/// The parts of `CaptureConfig` the capture thread shares with the callbacks.
#[derive(Default)]
struct SessionShared {
    standby: Arc<Standby>,
    /// The current encoder; replaced on an ABR reconfigure.
    encoder: Mutex<Option<Arc<Encoder>>>,
    /// Set by the engine (or by [`CaptureHandle::set_bitrate_bps`]) to ask for
    /// an IDR.
    force_keyframe: Arc<AtomicBool>,
    /// Session media epoch, shared with audio; stamped here when the engine
    /// left it at zero.
    epoch_us: Arc<AtomicU64>,
    stats: Arc<CaptureStats>,
    /// Shared with the session's still detector (plan 07 M2): counts frames
    /// whose content changed.
    motion_frames: Arc<AtomicU64>,
    /// Whether the one-time capture format log line was written.
    logged_format: AtomicBool,
    /// The newest complete frame and its PTS (`us`). Idle samples carry no
    /// pixels, so a keyframe request on a static screen re-encodes this one
    /// instead of waiting for the next change.
    last_frame: Mutex<Option<(sys::RetainedBuffer, u64)>>,
    first_image: std::sync::Condvar,
    /// Drops frames before the encoder while the person paused sharing.
    pause: Option<Arc<AtomicBool>>,
    /// Luma thumbnail of the last encoded frame. ScreenCaptureKit reports
    /// complete frames even when nothing moved; encoding them wastes the link
    /// and hides the still period the refinement pass waits for.
    signatures: Mutex<FrameSignatures>,
}

impl SessionShared {
    fn signatures(&self) -> std::sync::MutexGuard<'_, FrameSignatures> {
        self.signatures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Cold VideoToolbox setup can finish after the only image of a still
    /// desktop. Serialize publication with sample() and prime(): either they
    /// see the encoder or we submit their most recent complete image here.
    fn install_opening_encoder(&self, encoder: &Arc<Encoder>) {
        let mut signatures = self.signatures();
        let Ok(mut slot) = self.encoder.lock() else {
            return;
        };
        *slot = Some(Arc::clone(encoder));
        drop(slot);
        self.encode_cached(&mut signatures);
    }

    /// Encodes the newest complete frame again, as a keyframe when one is
    /// pending.
    fn encode_cached(&self, signatures: &mut FrameSignatures) {
        if self
            .pause
            .as_ref()
            .is_some_and(|p| p.load(Ordering::Relaxed))
        {
            return;
        }
        let cached = self.last_frame.lock().ok().and_then(|frame| frame.clone());
        let encoder = self.encoder.lock().ok().and_then(|slot| slot.clone());
        if let (Some((buffer, pts_us)), Some(encoder)) = (cached, encoder) {
            let now_us = sys::monotonic_now_us();
            if encoder.opening_pending(pts_us, now_us) {
                // This same image is still being encoded as the opening IDR.
                // Keep the request set for the next live sample or poll.
                return;
            }
            let first = signatures.sent_us == 0;
            let force = self.force_keyframe.swap(false, Ordering::Relaxed);
            signatures.sent(now_us);
            encoder.encode(&buffer.0, pts_us, now_us, first || force);
            if first {
                self.stats.captured.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// Commands the capture thread applies between frames.
enum Command {
    Stop,
    Bitrate(u32),
    Fps(u32),
    Reconfigure(CaptureTarget),
}

/// Thumbnail size for duplicate suppression (luma pixels).
const SIGNATURE_WIDTH: usize = 160;
const SIGNATURE_HEIGHT: usize = 90;
/// Side of one comparison block in the thumbnail.
const SIGNATURE_BLOCK: usize = 8;
/// Largest block mean at or below this counts as an unchanged frame.
///
/// A whole-frame mean (the first version, threshold 2) hid the cursor but also
/// suppressed the drifting wallpaper, which was fine for idle traffic. A hash
/// of any change (the second) saw the cursor but encoded the wallpaper at
/// ~22 fps, starving the encoder. Blocks separate the two: a pointer block
/// differs by ~15, uniform wallpaper drift by 1.
const UNCHANGED_DIFF: u32 = 4;

/// Longest a skipped frame may stay unsent.
///
/// The thumbnail reads about one pixel in twelve, so a typed letter can miss
/// it entirely and no threshold finds it. Sending the newest skipped frame at
/// this pace keeps the viewer current whatever the thumbnail misses, and holds
/// a drifting wallpaper to about ten frames a second.
const CATCH_UP: Duration = Duration::from_millis(100);

/// Swap the two thumbnails only when the frame goes to the encoder. Changes
/// below the threshold must accumulate against the last encoded picture.
#[derive(Default)]
struct FrameSignatures {
    previous: Vec<u8>,
    scratch: Vec<u8>,
    /// Whether the newest complete frame was skipped, so the viewer is behind.
    behind: bool,
    /// When a frame last went to the encoder.
    sent_us: u64,
}

impl FrameSignatures {
    // The first live picture has no reference. Leave its surface entirely
    // to VideoToolbox. The next picture establishes the comparison baseline.
    fn duplicate(&mut self, force: bool, read: impl FnOnce(&mut [u8]) -> bool) -> bool {
        self.sent_us != 0 && read(self.prepare()) && self.unchanged(force)
    }

    fn prepare(&mut self) -> &mut [u8] {
        self.scratch.resize(SIGNATURE_WIDTH * SIGNATURE_HEIGHT, 0);
        &mut self.scratch
    }

    fn unchanged(&mut self, force: bool) -> bool {
        let unchanged = signature_diff(&self.previous, &self.scratch) <= UNCHANGED_DIFF;
        if force || !unchanged {
            std::mem::swap(&mut self.previous, &mut self.scratch);
        }
        unchanged
    }

    fn catch_up_due(&self, now_us: u64) -> bool {
        u128::from(now_us.saturating_sub(self.sent_us)) >= CATCH_UP.as_micros()
    }

    /// Whether the cached frame must go out because no newer one came.
    fn take_overdue(&mut self, now_us: u64) -> bool {
        let overdue = self.behind && self.catch_up_due(now_us);
        if overdue {
            self.sent(now_us);
            // `scratch` is the thumbnail of that cached frame.
            std::mem::swap(&mut self.previous, &mut self.scratch);
        }
        overdue
    }

    fn sent(&mut self, now_us: u64) {
        self.behind = false;
        self.sent_us = now_us;
    }
}

/// Largest mean absolute luma difference over any [`SIGNATURE_BLOCK`] square.
fn signature_diff(previous: &[u8], current: &[u8]) -> u32 {
    if previous.len() != current.len() || current.is_empty() {
        return u32::MAX;
    }
    let width = SIGNATURE_WIDTH;
    let height = current.len() / width;
    if width == 0 || height == 0 {
        return u32::MAX;
    }
    let mut worst = 0u32;
    for block_y in (0..height).step_by(SIGNATURE_BLOCK) {
        let rows = SIGNATURE_BLOCK.min(height - block_y);
        let stripe = block_y * width..(block_y + rows) * width;
        if previous[stripe.clone()] == current[stripe] {
            continue;
        }
        for block_x in (0..width).step_by(SIGNATURE_BLOCK) {
            let columns = SIGNATURE_BLOCK.min(width - block_x);
            let mut total = 0u32;
            for y in block_y..block_y + rows {
                let row = y * width;
                for x in block_x..block_x + columns {
                    let Some(a) = previous.get(row + x) else {
                        return u32::MAX;
                    };
                    let Some(b) = current.get(row + x) else {
                        return u32::MAX;
                    };
                    total += u32::from(a.abs_diff(*b));
                }
            }
            let pixels = u32::try_from(rows * columns).unwrap_or(1);
            worst = worst.max(total / pixels);
        }
    }
    worst
}

/// Forwards capture frames from the ScreenCaptureKit queue to the encoder.
struct FrameDelegate {
    shared: Arc<SessionShared>,
}

impl sys::CaptureDelegate for FrameDelegate {
    fn sample(&self, kind: sys::SCStreamOutputType, sample: &sys::CMSampleBuffer) {
        if kind != sys::SCStreamOutputType::Screen {
            // System audio has its own stream across video capture restarts.
            return;
        }
        if !sys::sample_is_valid(sample) {
            return;
        }
        // Paused: drop before the encoder, so the viewer holds the last frame
        // it received and the reference chain is still intact on resume.
        if self
            .shared
            .pause
            .as_ref()
            .is_some_and(|pause| pause.load(Ordering::Relaxed))
        {
            return;
        }
        // An idle sample carries no new pixels, so it is not forwarded. A
        // pending keyframe is the exception: a viewer that connects to a
        // static screen must still get its first frame. Idle samples usually
        // have no image buffer, so re-encode the last complete frame.
        if sys::frame_status(sample) != Some(sys::SCFrameStatus::Complete) {
            if self.shared.force_keyframe.load(Ordering::Relaxed) {
                self.shared.encode_cached(&mut self.shared.signatures());
            }
            return;
        }
        let Some(buffer) = sys::image_buffer(sample) else {
            return;
        };
        let pts_us = sys::sample_pts_us(sample);
        // Held until this frame is sent or skipped, so the capture thread's
        // catch-up cannot send an older picture after it.
        let mut signatures = self.shared.signatures();
        if let Ok(mut frame) = self.shared.last_frame.lock() {
            let first = frame.is_none();
            *frame = Some((sys::RetainedBuffer(buffer.clone()), pts_us));
            if first {
                self.shared.first_image.notify_one();
            }
        }
        if !self.shared.logged_format.swap(true, Ordering::Relaxed) {
            let (width, height, format) = sys::pixel_buffer_description(&buffer);
            tracing::info!(
                width,
                height,
                format = format!("{format:08x}"),
                "capture buffer"
            );
        }
        let encoder = self
            .shared
            .encoder
            .lock()
            .ok()
            .and_then(|encoder| encoder.clone());
        let Some(encoder) = encoder else {
            return;
        };
        let now_us = sys::monotonic_now_us();
        let first = signatures.sent_us == 0;
        let send =
            self.shared.force_keyframe.load(Ordering::Relaxed) || signatures.catch_up_due(now_us);
        let unchanged = signatures.duplicate(send, |out| {
            sys::pixel_buffer_signature::<SIGNATURE_WIDTH>(&buffer, out)
        });
        if !unchanged {
            self.shared
                .stats
                .motion_frames
                .fetch_add(1, Ordering::Relaxed);
            self.shared.motion_frames.fetch_add(1, Ordering::Relaxed);
        }
        if !send && unchanged {
            // Keep the cached frame: a later keyframe or the catch-up sends it.
            signatures.behind = true;
            self.shared.stats.unchanged.fetch_add(1, Ordering::Relaxed);
            return;
        }
        signatures.sent(now_us);
        let force = self.shared.force_keyframe.swap(false, Ordering::Relaxed);
        encoder.encode(&buffer, pts_us, now_us, first || force);
        self.shared.stats.captured.fetch_add(1, Ordering::Relaxed);
    }

    fn wait_for_image(&self, timeout: Duration) -> bool {
        let frame = self
            .shared
            .last_frame
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (frame, _) = self
            .shared
            .first_image
            .wait_timeout_while(frame, timeout, |image| image.is_none())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        frame.is_some()
    }

    fn prime(&self, buffer: &sys::RetainedBuffer, pts_us: u64) {
        if self
            .shared
            .pause
            .as_ref()
            .is_some_and(|pause| pause.load(Ordering::Relaxed))
        {
            return;
        }
        // Serialize with sample() and the still-screen refinement pass.
        // Once a live frame wins, a late screenshot must never replace it.
        let mut signatures = self.shared.signatures();
        {
            let Ok(mut frame) = self.shared.last_frame.lock() else {
                return;
            };
            if frame.is_some() {
                return;
            }
            *frame = Some((buffer.clone(), pts_us));
        }
        self.shared.encode_cached(&mut signatures);
    }

    fn stopped(&self, message: &str) {
        self.shared
            .stats
            .stream_errors
            .fetch_add(1, Ordering::Relaxed);
        tracing::warn!(message, "capture stopped with an error");
    }
}

struct OpeningCapture {
    session: SessionConfig,
    content: sys::ContentRequest,
    encoder: mpsc::Receiver<Result<Arc<Encoder>, String>>,
}

/// The capture thread body: start, service commands, tear down.
// `config` is moved into the thread and read for the whole session, so it is
// taken by value rather than cloned twice.
#[allow(clippy::needless_pass_by_value)]
fn run_capture(
    opening: OpeningCapture,
    config: CaptureConfig,
    shared: Arc<SessionShared>,
    timeline: Arc<MediaTimeline>,
    sink: Arc<dyn FrameSink>,
    ready: &mpsc::Sender<Result<(), String>>,
    commands: &mpsc::Receiver<Command>,
) {
    // Every extra scheduling delay here is latency the viewer sees.
    sys::set_user_interactive_qos();
    let mut last_stats = std::time::Instant::now();
    let mut last_encoded = 0u64;
    let mut last_unchanged = 0u64;
    shared.force_keyframe.store(false, Ordering::Relaxed);
    // The engine stamps the epoch before opening capture; a direct caller may
    // not have, and audio and video must share one timeline.
    if shared.epoch_us.load(Ordering::Relaxed) == 0 {
        shared
            .epoch_us
            .store(sys::monotonic_now_us(), Ordering::Relaxed);
    }

    // A reconnect negotiates again. Adaptive bitrate and in-session
    // resizes should not change the initial settings we prepare for.
    let initial = opening.session;
    let mut session = initial;
    let mut running = match start_session(opening, &shared, sink) {
        Ok(running) => running,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if ready.send(Ok(())).is_err() {
        // The engine went away while we were starting; stop cleanly.
        running.stop();
        return;
    }

    loop {
        if config.stop.load(Ordering::Relaxed) {
            break;
        }
        if last_stats.elapsed() >= std::time::Duration::from_secs(30) {
            let encoded = shared.stats.captured.load(Ordering::Relaxed);
            let unchanged = shared.stats.unchanged.load(Ordering::Relaxed);
            tracing::info!(
                encoded = encoded.saturating_sub(last_encoded),
                unchanged = unchanged.saturating_sub(last_unchanged),
                "capture 30 s: encoded vs unchanged"
            );
            last_encoded = encoded;
            last_unchanged = unchanged;
            last_stats = std::time::Instant::now();
        }
        match commands.recv_timeout(STOP_POLL) {
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                // A forced keyframe must not wait for ScreenCaptureKit to
                // deliver a sample. On a still screen its idle callbacks are
                // more than a second apart, and the viewer kept showing the
                // last scrolling frame for 1.9 s after a scroll stop until the
                // next callback re-encoded the cached frame. Encoding here
                // bounds the refinement (and a viewer's keyframe request) by
                // STOP_POLL plus the encode.
                // The same goes for a small change that was the last one before
                // the screen went still.
                let mut signatures = shared.signatures();
                let paused = shared
                    .pause
                    .as_ref()
                    .is_some_and(|pause| pause.load(Ordering::Relaxed));
                if shared.force_keyframe.load(Ordering::Relaxed)
                    || (!paused && signatures.take_overdue(sys::monotonic_now_us()))
                {
                    shared.encode_cached(&mut signatures);
                }
            }
            Ok(Command::Bitrate(bitrate_bps)) => {
                if let Some(encoder) = &running.encoder {
                    encoder.set_bitrate_bps(bitrate_bps);
                }
                // The decoder must resynchronise at the new rate.
                shared.force_keyframe.store(true, Ordering::Relaxed);
            }
            Ok(Command::Fps(fps)) => {
                // Only the capture interval changes, unless the new rate
                // crosses QUALITY_MAX_FPS: then the encoder is swapped for one
                // with the other rate control, without restarting capture.
                let result = match &mut running.stream {
                    Some(stream) => stream.set_frame_rate(fps),
                    None => Ok(()),
                };
                if let Err(error) = result {
                    tracing::warn!(fps, %error, "could not change the capture frame rate");
                    continue;
                }
                let next = SessionConfig {
                    fps: fps.max(1),
                    ..session
                };
                if next.constant_quality() != session.constant_quality()
                    && let Err(error) = swap_encoder(next, &shared, &timeline, &mut running)
                {
                    tracing::warn!(fps, %error, "could not switch the encoder rate control");
                }
                session = next;
            }
            Ok(Command::Reconfigure(target)) => {
                match reconfigure(session, &shared, &timeline, &mut running, target) {
                    Ok(next) => session = next,
                    Err(error) => {
                        tracing::error!(%error, "capture reconfigure failed; stopping capture");
                        break;
                    }
                }
            }
        }
    }

    let delivered = running
        .encoder
        .as_ref()
        .is_some_and(|encoder| encoder.has_keyframe());
    running.stop();
    if delivered
        && !shared
            .pause
            .as_ref()
            .is_some_and(|pause| pause.load(Ordering::Relaxed))
    {
        shared.standby.replenish(initial);
    }
}

/// One live stream plus the encoder its frames go to.
struct Running {
    stream: Option<sys::CaptureStream>,
    encoder: Option<Arc<Encoder>>,
    sink: Arc<dyn FrameSink>,
}

impl Running {
    fn stop(mut self) {
        if let Some(encoder) = self.encoder.take() {
            encoder.finish();
        }
        if let Some(stream) = self.stream.take() {
            stream.stop();
        }
    }
}

fn start_session(
    opening: OpeningCapture,
    shared: &Arc<SessionShared>,
    sink: Arc<dyn FrameSink>,
) -> Result<Running, String> {
    let session = opening.session;
    let delegate: Arc<dyn sys::CaptureDelegate> = Arc::new(FrameDelegate {
        shared: Arc::clone(shared),
    });
    let stream = sys::CaptureStream::start(
        opening.content,
        session.width,
        session.height,
        session.fps,
        session.show_cursor,
        &delegate,
    );
    // A successful open requires both halves. A lost opener also owns
    // no session, so shut down any stream that already started.
    let encoder = match opening
        .encoder
        .recv()
        .unwrap_or_else(|_| Err("encoder startup cancelled".into()))
    {
        Ok(encoder) => encoder,
        Err(error) => {
            if let Ok(active) = stream {
                active.stop();
            }
            return Err(error);
        }
    };
    match stream {
        Ok(stream) => Ok(Running {
            stream: Some(stream),
            encoder: Some(encoder),
            sink,
        }),
        Err(error) => {
            encoder.finish();
            if let Ok(mut slot) = shared.encoder.lock() {
                *slot = None;
            }
            Err(error)
        }
    }
}

/// Rebuilds capture and encode at a new size and bitrate.
///
/// This is the Swift host's ABR restart: a fresh `SCStream` and a fresh
/// `VTCompressionSession`. The new session starts with an IDR and a reset PTS
/// timeline, which is what resynchronises the client.
fn reconfigure(
    session: SessionConfig,
    shared: &Arc<SessionShared>,
    timeline: &Arc<MediaTimeline>,
    running: &mut Running,
    target: CaptureTarget,
) -> Result<SessionConfig, String> {
    let next = SessionConfig {
        width: even(target.width),
        height: even(target.height),
        bitrate_bps: target.bitrate_bps.max(1_000),
        ..session
    };
    // When only the bitrate ceiling changed, update VideoToolbox in place
    // instead of tearing down ScreenCaptureKit and emitting an IDR burst.
    if next.width == session.width && next.height == session.height {
        if let Some(encoder) = &running.encoder {
            encoder.set_bitrate_bps(next.bitrate_bps);
        }
        return Ok(next);
    }
    // Build the replacement encoder first: if VideoToolbox cannot serve the new
    // size, the running session keeps going untouched.
    let encoder = Arc::new(start_encoder(&next, Arc::clone(&running.sink), timeline)?);
    if let Some(stream) = running.stream.take() {
        stream.stop();
    }
    if let Some(previous) = running.encoder.take() {
        previous.finish();
    }
    // Neither the old dimensions nor the old encoder can serve the
    // replacement stream, whose first callback may run inside start().
    if let Ok(mut frame) = shared.last_frame.lock() {
        *frame = None;
    }
    *shared.signatures() = FrameSignatures::default();
    if let Ok(mut slot) = shared.encoder.lock() {
        *slot = Some(Arc::clone(&encoder));
    }
    let delegate: Arc<dyn sys::CaptureDelegate> = Arc::new(FrameDelegate {
        shared: Arc::clone(shared),
    });
    match sys::CaptureStream::start(
        sys::request_content(next.display_id),
        next.width,
        next.height,
        next.fps,
        next.show_cursor,
        &delegate,
    ) {
        Ok(stream) => {
            running.stream = Some(stream);
            running.encoder = Some(encoder);
            Ok(next)
        }
        Err(error) => {
            encoder.finish();
            if let Ok(mut slot) = shared.encoder.lock() {
                *slot = None;
            }
            Err(error)
        }
    }
}

/// Creates the VideoToolbox encoder for `session`, with the rate control its
/// frame rate allows.
fn start_encoder(
    session: &SessionConfig,
    sink: Arc<dyn FrameSink>,
    timeline: &Arc<MediaTimeline>,
) -> Result<Encoder, String> {
    let constant_quality = session.constant_quality();
    if session.quality && !constant_quality {
        tracing::info!(
            fps = session.fps,
            max_quality_fps = QUALITY_MAX_FPS,
            "frame rate above the constant-quality limit; using the low-latency encoder"
        );
    }
    Encoder::start(
        session.codec,
        session.width,
        session.height,
        session.fps,
        session.bitrate_bps,
        constant_quality,
        session.quality_factor,
        sink,
        Arc::clone(timeline),
    )
}

/// Replaces the encoder without restarting ScreenCaptureKit.
///
/// The slot is emptied before the old encoder is flushed, so no frame reaches
/// the new encoder while the old one still emits: a late P-frame after the new
/// IDR would corrupt the viewer's picture. Samples that arrive in the gap are
/// skipped, and the forced keyframe re-encodes the cached frame if the screen
/// is still.
fn swap_encoder(
    next: SessionConfig,
    shared: &Arc<SessionShared>,
    timeline: &Arc<MediaTimeline>,
    running: &mut Running,
) -> Result<(), String> {
    let encoder = Arc::new(start_encoder(&next, Arc::clone(&running.sink), timeline)?);
    if let Ok(mut slot) = shared.encoder.lock() {
        *slot = None;
    }
    if let Some(previous) = running.encoder.take() {
        previous.finish();
    }
    if let Ok(mut slot) = shared.encoder.lock() {
        *slot = Some(Arc::clone(&encoder));
    }
    running.encoder = Some(encoder);
    shared.force_keyframe.store(true, Ordering::Relaxed);
    tracing::info!(
        fps = next.fps,
        constant_quality = next.constant_quality(),
        "encoder swapped for the new frame rate"
    );
    Ok(())
}

fn even(value: u32) -> u32 {
    value.max(2) & !1
}

/// One running capture session, controlled from the engine thread.
struct MacCaptureHandle {
    commands: mpsc::Sender<Command>,
    force_keyframe: Arc<AtomicBool>,
    stats: Arc<CaptureStats>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureHandle for MacCaptureHandle {
    fn reconfigure(&mut self, target: CaptureTarget) {
        if let Err(error) = self.commands.send(Command::Reconfigure(target)) {
            tracing::warn!(%error, "capture thread is gone; reconfigure dropped");
        }
    }

    fn set_bitrate_bps(&mut self, bitrate_bps: u32) {
        // the trait asks for an IDR as well; the thread sets the flag after the
        // new rate is latched, so the IDR is encoded at the new rate.
        if let Err(error) = self.commands.send(Command::Bitrate(bitrate_bps)) {
            tracing::warn!(%error, "capture thread is gone; bitrate change dropped");
        }
    }

    fn set_fps(&mut self, fps: u32) {
        if let Err(error) = self.commands.send(Command::Fps(fps)) {
            tracing::warn!(%error, "capture thread is gone; frame rate change dropped");
        }
    }

    fn request_keyframe(&mut self) {
        self.force_keyframe.store(true, Ordering::Relaxed);
    }

    fn motion_frames(&self) -> u64 {
        self.stats.motion_frames.load(Ordering::Relaxed)
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(Command::Stop);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("capture thread panicked");
        }
    }
}

impl Drop for MacCaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SIGNATURE_HEIGHT, SIGNATURE_WIDTH, UNCHANGED_DIFF, can_adopt_display, signature_diff,
    };
    use std::time::Duration;

    #[test]
    #[ignore = "requires VideoToolbox on a Mac"]
    fn cold_encoder_and_only_image_can_arrive_in_either_order() {
        use super::{FrameDelegate, SessionShared, sys};
        use crate::annexb::WireCodec;
        use crate::encoder::{DEFAULT_QUALITY_FACTOR, Encoder};
        use crate::timeline::MediaTimeline;
        use oyna_host_engine::{EncodedFrame, FrameSink};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use sys::CaptureDelegate;

        struct Frames(std::sync::mpsc::Sender<bool>);
        impl FrameSink for Frames {
            fn on_encoded(&self, frame: EncodedFrame<'_>) {
                let _ = self.0.send(frame.keyframe && !frame.data.is_empty());
            }
        }
        let image = sys::RetainedBuffer(sys::create_pixel_buffer(1280, 720).unwrap());
        sys::fill_test_pattern(&image.0, 0).unwrap();
        for codec in [WireCodec::H264, WireCodec::Hevc] {
            for (image_first, pause_before_install) in [(true, false), (false, false), (true, true)]
            {
                let pause = Arc::new(AtomicBool::new(false));
                let shared = Arc::new(SessionShared {
                    pause: Some(Arc::clone(&pause)),
                    ..SessionShared::default()
                });
                let delegate = FrameDelegate {
                    shared: Arc::clone(&shared),
                };
                let (tx, rx) = std::sync::mpsc::channel();
                let encoder = Arc::new(
                    Encoder::start(
                        codec,
                        1280,
                        720,
                        30,
                        8_000_000,
                        true,
                        DEFAULT_QUALITY_FACTOR,
                        Arc::new(Frames(tx)),
                        MediaTimeline::new(),
                    )
                    .unwrap(),
                );
                if image_first {
                    delegate.prime(&image, 1_000_000);
                }
                pause.store(pause_before_install, Ordering::Relaxed);
                shared.install_opening_encoder(&encoder);
                if !image_first {
                    delegate.prime(&image, 1_000_000);
                }
                // A second, late still cannot submit the opening image twice.
                delegate.prime(&image, 1_033_333);
                if !pause_before_install {
                    assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
                }
                encoder.finish();
                assert!(rx.try_recv().is_err());
                assert_eq!(
                    shared.stats.captured.load(Ordering::Relaxed),
                    u64::from(!pause_before_install)
                );
            }
        }
    }

    #[test]
    fn startup_still_cannot_replace_a_live_frame_or_prime_while_paused() {
        use super::{FrameDelegate, SessionShared, sys};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use sys::CaptureDelegate;

        let pause = Arc::new(AtomicBool::new(true));
        let shared = Arc::new(SessionShared {
            pause: Some(Arc::clone(&pause)),
            ..SessionShared::default()
        });
        let delegate = FrameDelegate {
            shared: Arc::clone(&shared),
        };
        let still = sys::RetainedBuffer(sys::create_pixel_buffer(64, 64).unwrap());
        delegate.prime(&still, 1);
        assert!(shared.last_frame.lock().unwrap().is_none());

        pause.store(false, Ordering::Relaxed);
        delegate.prime(&still, 2);
        assert_eq!(shared.last_frame.lock().unwrap().as_ref().unwrap().1, 2);
        let live = sys::RetainedBuffer(sys::create_pixel_buffer(64, 64).unwrap());
        *shared.last_frame.lock().unwrap() = Some((live, 4));
        delegate.prime(&still, 3);
        assert_eq!(shared.last_frame.lock().unwrap().as_ref().unwrap().1, 4);
    }

    #[test]
    fn earlier_greeting_expiry_cannot_discard_a_replacement() {
        use super::{PendingDisplay, expire_display, sys};
        let lookup = PendingDisplay::new(5, Some((1920, 1080)), || {
            Some(sys::ContentRequest::disconnected())
        });
        let started = lookup.started;
        let slot = std::sync::Mutex::new(Some(lookup));
        expire_display(
            &slot,
            started.checked_sub(Duration::from_millis(1)).unwrap(),
        );
        assert!(slot.lock().unwrap().is_some());
        expire_display(&slot, started);
        assert!(slot.lock().unwrap().is_none());
    }

    #[test]
    fn greeting_geometry_is_single_use_and_rechecks_the_live_display() {
        use super::{DISPLAY_LOOKUP_TTL, PendingDisplay, sys};
        let size = (1920, 1080);
        let request =
            |pixels| PendingDisplay::new(5, pixels, || Some(sys::ContentRequest::disconnected()));
        let mut early = request(Some(size));
        let info = early.take_geometry(5, size).unwrap();
        assert_eq!((info.index, info.width, info.height), (0, size.0, size.1));
        assert!(early.take_geometry(5, size).is_none());
        assert!(request(None).take_geometry(5, size).is_none());
        assert!(request(Some(size)).take_geometry(6, size).is_none());
        assert!(request(Some(size)).take_geometry(5, (800, 600)).is_none());
        let mut expired = request(Some(size));
        expired.started = expired.started.checked_sub(DISPLAY_LOOKUP_TTL).unwrap();
        assert!(expired.take_geometry(5, size).is_none());
    }

    #[test]
    fn only_a_recent_lookup_for_the_same_display_can_be_adopted() {
        assert!(can_adopt_display(5, 5, Duration::from_millis(249)));
        assert!(!can_adopt_display(5, 6, Duration::ZERO));
        assert!(!can_adopt_display(5, 5, Duration::from_millis(250)));
    }

    fn blank() -> Vec<u8> {
        vec![0u8; SIGNATURE_WIDTH * SIGNATURE_HEIGHT]
    }

    #[test]
    fn first_frame_skips_mapping_then_duplicate_suppression_resumes() {
        let mut signatures = super::FrameSignatures::default();
        assert!(!signatures.duplicate(false, |_| panic!("mapped first image")));
        assert_eq!(signatures.scratch.capacity(), 0);
        signatures.sent(1_000);
        let read = |out: &mut [u8]| {
            out.fill(42);
            true
        };
        assert!(!signatures.duplicate(false, read));
        signatures.sent(2_000);
        assert!(signatures.duplicate(false, read));
    }

    #[test]
    fn skipped_frames_keep_the_last_encoded_reference_and_forced_frames_replace_it() {
        let mut signatures = super::FrameSignatures::default();
        signatures.prepare().fill(0);
        assert!(!signatures.unchanged(false));
        signatures.prepare().fill(4);
        assert!(signatures.unchanged(false));
        signatures.prepare().fill(5);
        assert!(!signatures.unchanged(false));
        signatures.prepare().fill(9);
        assert!(signatures.unchanged(true));
        signatures.prepare().fill(10);
        assert!(signatures.unchanged(false));
        // Include the final two-row block at the bottom right.
        let current = signatures.prepare();
        *current.last_mut().unwrap() = 255;
        assert!(!signatures.unchanged(false));
    }

    #[test]
    fn a_change_the_thumbnail_misses_is_sent_within_the_catch_up_time() {
        let limit = u64::try_from(super::CATCH_UP.as_micros()).unwrap();
        let mut signatures = super::FrameSignatures::default();
        signatures.prepare().fill(0);
        assert!(!signatures.unchanged(false));
        signatures.sent(1_000);
        assert!(
            !signatures.take_overdue(1_000 + limit),
            "nothing was skipped"
        );

        // The screen changed by less than the thumbnail can see, then stopped.
        signatures.prepare().fill(1);
        assert!(signatures.unchanged(signatures.catch_up_due(2_000)));
        signatures.behind = true;
        assert!(!signatures.take_overdue(999 + limit), "too early");
        assert!(signatures.take_overdue(1_000 + limit));
        assert!(!signatures.take_overdue(1_000 + 2 * limit), "sent once");
    }

    #[test]
    fn identical_thumbnails_are_unchanged() {
        let frame = blank();
        assert_eq!(signature_diff(&frame, &frame), 0);
    }

    #[test]
    fn a_moving_cursor_is_not_unchanged() {
        let mut after = blank();
        // A 2x2 bright footprint in one 8x8 block: block mean 15, above 4.
        for y in 20..22 {
            for x in 20..22 {
                after[y * SIGNATURE_WIDTH + x] = 255;
            }
        }
        assert!(signature_diff(&blank(), &after) > UNCHANGED_DIFF);
    }

    #[test]
    fn drifting_wallpaper_is_still_unchanged() {
        let mut before = blank();
        let mut after = blank();
        for index in 0..before.len() {
            before[index] = 100;
            after[index] = 101;
        }
        assert_eq!(signature_diff(&before, &after), 1);
    }

    #[test]
    fn a_full_block_change_is_loud() {
        let mut after = blank();
        for y in 0..8 {
            for x in 0..8 {
                after[y * SIGNATURE_WIDTH + x] = 120;
            }
        }
        assert_eq!(signature_diff(&blank(), &after), 120);
    }
}
