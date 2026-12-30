//! The `--encodetest` and `--selftest` drivers.
//!
//! Both are ports of the Swift host's commands:
//!
//! - the encode test pushes a synthetic moving pattern through the real
//!   VideoToolbox path, so "is the encoder working on this Mac?" is answered
//!   without a Screen Recording grant;
//! - the self test captures the display through the same backend the engine
//!   uses, so a pass proves capture *and* encode.
//!
//! They live here rather than in the binary so the tests see the same types the
//! CLI does, and so `unsafe` stays inside [`crate::sys`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use oyna_host_engine::{CaptureConfig, DisplaySource, EncodedFrame, FrameSink};

use crate::annexb::WireCodec;
use crate::capture::MacDisplaySource;
use crate::displays::{self, fit_size, match_refresh};
use crate::encoder::RateControl;
use crate::encoder::{DEFAULT_QUALITY_FACTOR, Encoder};
use crate::sys;
use crate::timeline::MediaTimeline;

/// How long the encode test waits for VideoToolbox to deliver buffered frames,
/// as the Swift host does after invalidating the session.
const FLUSH_DELAY: Duration = Duration::from_millis(300);
/// How long the self test waits after stopping capture, as the Swift host does.
const SELFTEST_FLUSH_DELAY: Duration = Duration::from_millis(200);

/// What the encode test should produce.
#[derive(Debug, Clone, Copy)]
pub struct EncodeTestOptions {
    /// Encoded width in pixels.
    pub width: u32,
    /// Encoded height in pixels.
    pub height: u32,
    /// Wire codec.
    pub codec: WireCodec,
    /// Frame rate the pattern is generated at.
    pub fps: u32,
    /// Length of the test in seconds.
    pub seconds: f64,
    /// Encoder bitrate ceiling in bits per second.
    pub bitrate_bps: u32,
    /// Constant quality or VBR.
    pub rate_control: RateControl,
    /// Constant-quality factor, 0.5 to 0.95.
    pub quality_factor: f64,
}

impl Default for EncodeTestOptions {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            codec: WireCodec::H264,
            fps: 144,
            seconds: 5.0,
            bitrate_bps: 20_000_000,
            rate_control: RateControl::Quality,
            quality_factor: DEFAULT_QUALITY_FACTOR,
        }
    }
}

/// What an encode test produced.
#[derive(Debug, Clone, Copy, Default)]
pub struct EncodeTestReport {
    /// Frames VideoToolbox delivered.
    pub encoded: u64,
    /// Keyframes among them.
    pub keyframes: u64,
    /// Annex-B bytes written.
    pub bytes: u64,
}

/// What the audio test should do.
#[derive(Debug, Clone, Copy)]
pub struct AudioTestOptions {
    /// Display index whose audio is captured; system audio is machine-wide.
    pub display_index: usize,
    /// Capture duration in seconds.
    pub seconds: f64,
    /// Opus bitrate in bits per second.
    pub bitrate_bps: i32,
    /// Encode Opus; otherwise send PCM.
    pub opus: bool,
}

impl Default for AudioTestOptions {
    fn default() -> Self {
        Self {
            display_index: 0,
            seconds: 5.0,
            bitrate_bps: crate::opus::DEFAULT_BITRATE_BPS,
            opus: true,
        }
    }
}

/// What an audio test captured and sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioTestReport {
    /// 20 ms frames sent.
    pub frames: u64,
    /// Payload bytes sent (PCM body or Opus packets, headers excluded).
    pub bytes: u64,
    /// Packets whose payload was all zero bytes (PCM silence, or an Opus
    /// packet with no payload; a decoded-silence check lives in the unit tests).
    pub silent: u64,
    /// Duration actually measured, in seconds.
    pub seconds: f64,
}

/// Captures system audio and encodes it, without a viewer and without a wire.
///
/// This is `--audiotest`: the same `MacAudioSource` the engine uses, the same
/// 20 ms chunking and the same Opus encoder, so "does audio capture work on this
/// Mac?" is answered with numbers instead of a silent viewer. It needs the
/// Screen Recording grant (ScreenCaptureKit audio rides on it) and a display,
/// like `--selftest`.
///
/// # Errors
///
/// The audio source's own message: no output device, no Screen Recording
/// grant, or a stream that started but delivered nothing.
pub fn run_audio_test(options: &AudioTestOptions) -> Result<AudioTestReport, String> {
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64};

    use oyna_host_engine::AudioSource;
    use oyna_protocol::AudioMode;

    use crate::audio::MacAudioSource;
    use crate::timeline::MediaTimeline;

    let timeline = MediaTimeline::starting_now();
    let source = MacAudioSource::new(options.display_index, timeline);
    let (packet_tx, mut packet_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let stop = Arc::new(AtomicBool::new(false));
    let handle = source.start(oyna_host_engine::AudioConfig {
        output: oyna_host_engine::AudioOutput {
            packet_tx,
            sender: None,
        },
        mode: Arc::new(AtomicU8::new(if options.opus {
            AudioMode::Opus as u8
        } else {
            AudioMode::Pcm as u8
        })),
        game: Arc::new(AtomicBool::new(false)),
        stop: Arc::clone(&stop),
        epoch_us: Arc::new(AtomicU64::new(0)),
        bitrate_bps: options.bitrate_bps,
        redundancy: 0,
    })?;

    let started = std::time::Instant::now();
    let deadline = started + Duration::from_secs_f64(options.seconds.max(0.1));
    let mut report = AudioTestReport::default();
    while std::time::Instant::now() < deadline {
        match packet_rx.try_recv() {
            Ok(packet) => {
                report.frames += 1;
                // The OYN1 header and the 16-byte audio header carry no media.
                let payload = packet
                    .get(oyna_protocol::HEADER_SIZE + oyna_protocol::AUDIO_HEADER_SIZE..)
                    .unwrap_or_default();
                report.bytes += payload.len() as u64;
                if payload.iter().all(|byte| *byte == 0) {
                    report.silent += 1;
                }
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => break,
        }
    }
    report.seconds = started.elapsed().as_secs_f64();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    handle.stop();
    Ok(report)
}

/// Encodes a synthetic moving pattern and hands the bytes to `sink`.
///
/// # Errors
///
/// A message when the encoder cannot be created or a pixel buffer cannot be
/// allocated.
pub fn run_encode_test(
    options: &EncodeTestOptions,
    sink: Arc<dyn FrameSink>,
) -> Result<EncodeTestReport, String> {
    let width = even(options.width.max(2));
    let height = even(options.height.max(2));
    let fps = options.fps.max(1);
    let counting = CountingSink::new(sink);
    let encoder = Encoder::start(
        options.codec,
        width,
        height,
        fps,
        options.bitrate_bps.max(1000),
        options.rate_control == RateControl::Quality,
        options.quality_factor,
        counting.clone(),
        MediaTimeline::new(),
    )?;

    // `--seconds` is validated by the CLI; the frame count is bounded by it.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = (options.seconds.max(0.1) * f64::from(fps)).max(1.0) as u32;
    let frame_duration = 1_000_000 / u64::from(fps);
    for index in 0..total {
        let buffer = sys::create_pixel_buffer(width as usize, height as usize)?;
        // The pattern is the Swift host's: horizontal bands that shift with the
        // frame index, and a slowly rotating chroma offset.
        sys::fill_test_pattern(&buffer, index as usize)?;
        let encoder = &encoder;
        encoder.encode(
            &buffer,
            u64::from(index) * frame_duration,
            sys::monotonic_now_us(),
            index == 0,
        );
    }

    encoder.finish();
    std::thread::sleep(FLUSH_DELAY);
    Ok(counting.snapshot())
}

/// What the self test should do.
#[derive(Debug, Clone, Copy)]
pub struct SelfTestOptions {
    /// Display index in the backend's numbering (0 = main display).
    pub monitor: usize,
    /// Width cap; zero means the native display size.
    pub max_width: u32,
    /// Height cap; zero means the native display size.
    pub max_height: u32,
    /// Frame rate.
    pub fps: u32,
    /// Encoder bitrate ceiling in bits per second.
    pub bitrate_bps: u32,
    /// Wire codec.
    pub codec: WireCodec,
    /// Constant quality or VBR.
    pub rate_control: RateControl,
    /// Constant-quality factor.
    pub quality_factor: f64,
    /// Capture the pointer.
    pub show_cursor: bool,
    /// Raise the display refresh rate to `fps` first.
    pub match_refresh: bool,
    /// Capture duration in seconds.
    pub seconds: f64,
}

impl Default for SelfTestOptions {
    fn default() -> Self {
        Self {
            monitor: 0,
            max_width: 0,
            max_height: 0,
            fps: 144,
            bitrate_bps: 20_000_000,
            codec: WireCodec::H264,
            rate_control: RateControl::Quality,
            quality_factor: DEFAULT_QUALITY_FACTOR,
            show_cursor: false,
            match_refresh: false,
            seconds: 5.0,
        }
    }
}

/// What a self test produced.
#[derive(Debug, Clone, Copy, Default)]
pub struct SelfTestReport {
    /// Complete frames ScreenCaptureKit delivered.
    pub captured: u64,
    /// Frames VideoToolbox delivered.
    pub encoded: u64,
    /// Keyframes among them.
    pub keyframes: u64,
    /// Annex-B bytes written.
    pub bytes: u64,
    /// The encoded size the capture ran at.
    pub width: u32,
    /// The encoded size the capture ran at.
    pub height: u32,
}

/// Captures the display and encodes it for `seconds`, handing bytes to `sink`.
///
/// # Errors
///
/// A message when the display is missing, the refresh rate cannot be applied,
/// or capture cannot start (including a refused Screen Recording grant).
pub fn run_self_test(
    options: &SelfTestOptions,
    sink: Arc<dyn FrameSink>,
) -> Result<SelfTestReport, String> {
    let source = MacDisplaySource::new()
        .with_show_cursor(options.show_cursor)
        .with_quality_factor(options.quality_factor);
    let info = source.display(options.monitor)?;
    let (width, height) = fit_size(
        info.width,
        info.height,
        options.max_width,
        options.max_height,
    );
    let fps = options.fps.max(1);

    if !sys::preflight_screen_recording() {
        tracing::warn!(
            "Screen Recording permission not granted for this process; macOS will prompt on the first capture"
        );
    }
    if options.match_refresh {
        let display_id = displays::display_id(options.monitor)?;
        let actual = match_refresh(display_id, info.width, info.height, fps);
        if actual > 0.0 && f64::from(fps) > actual + 0.5 {
            tracing::info!(fps, actual, "display refresh limits the stream");
        }
    }

    let counting = CountingSink::new(sink);
    let captured = Arc::clone(&source.stats());
    let config = CaptureConfig {
        display_index: options.monitor,
        display_width: info.width,
        display_height: info.height,
        width,
        height,
        fps,
        bitrate_bps: options.bitrate_bps.max(1000),
        codec: options.codec.wire_id(),
        encode_quality: options.rate_control == RateControl::Quality,
        epoch_us: Arc::new(AtomicU64::new(0)),
        stop: Arc::new(AtomicBool::new(false)),
        force_keyframe: Arc::new(AtomicBool::new(false)),
        motion_frames: Arc::new(AtomicU64::new(0)),
    };
    let mut handle = source.open(config, counting.clone())?;
    std::thread::sleep(Duration::from_secs_f64(options.seconds.max(0.1)));
    // The engine stops capture the same way; this also flushes VideoToolbox.
    handle.stop();
    std::thread::sleep(SELFTEST_FLUSH_DELAY);

    let report = counting.snapshot();
    Ok(SelfTestReport {
        captured: captured.captured.load(Ordering::Relaxed),
        encoded: report.encoded,
        keyframes: report.keyframes,
        bytes: report.bytes,
        width,
        height,
    })
}

/// Counts what a sink delivered so the commands can print a summary.
struct CountingSink {
    inner: Arc<dyn FrameSink>,
    stats: Arc<Stats>,
}

impl CountingSink {
    fn new(inner: Arc<dyn FrameSink>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            stats: Arc::new(Stats::default()),
        })
    }

    fn snapshot(&self) -> EncodeTestReport {
        EncodeTestReport {
            encoded: self.stats.encoded.load(Ordering::Relaxed),
            keyframes: self.stats.keyframes.load(Ordering::Relaxed),
            bytes: self.stats.bytes.load(Ordering::Relaxed),
        }
    }
}

impl FrameSink for CountingSink {
    fn on_encoded(&self, frame: EncodedFrame<'_>) {
        self.stats.encoded.fetch_add(1, Ordering::Relaxed);
        self.stats
            .bytes
            .fetch_add(frame.data.len() as u64, Ordering::Relaxed);
        if frame.keyframe {
            self.stats.keyframes.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.on_encoded(frame);
    }
}

#[derive(Debug, Default)]
struct Stats {
    encoded: AtomicU64,
    keyframes: AtomicU64,
    bytes: AtomicU64,
}

fn even(value: u32) -> u32 {
    value.max(2) & !1
}

/// A still desktop may have no second image. Its first IDR must
/// leave the same compression session usable when motion resumes.
#[cfg(test)]
#[test]
#[ignore = "requires VideoToolbox on a Mac"]
fn first_frame_before_followup_and_encoder_stays_live() {
    struct Frames(std::sync::mpsc::Sender<(bool, u64)>);
    impl FrameSink for Frames {
        fn on_encoded(&self, frame: EncodedFrame<'_>) {
            if !frame.data.is_empty() {
                let _ = self.0.send((frame.keyframe, frame.pts_us));
            }
        }
    }

    let buffer = sys::create_pixel_buffer(1280, 720).unwrap();
    sys::fill_test_pattern(&buffer, 0).unwrap();
    for codec in [WireCodec::H264, WireCodec::Hevc] {
        let (tx, rx) = std::sync::mpsc::channel();
        let encoder = Encoder::start(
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
        .unwrap();
        encoder.encode(&buffer, 1_000_000, sys::monotonic_now_us(), true);
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(first.0);
        // The sink must see the gate open even for a synchronous callback.
        // Use an early timestamp so the safety timeout cannot pass this test.
        assert!(!encoder.opening_pending(1_000_000, 0));
        encoder.encode(&buffer, 1_033_333, sys::monotonic_now_us(), false);
        let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(second.1 > first.1);
        encoder.finish();
        assert!(rx.try_recv().is_err());
    }
}

/// Exercise actual encoder startup without reading a display. Allocate and
/// paint the synthetic source before timing each fresh session.
#[cfg(test)]
#[test]
#[ignore = "requires VideoToolbox on a Mac"]
fn measure_encoder_startup() {
    use std::time::Instant;
    struct FirstFrame(std::sync::mpsc::Sender<Instant>);
    impl FrameSink for FirstFrame {
        fn on_encoded(&self, frame: EncodedFrame<'_>) {
            if frame.keyframe && !frame.data.is_empty() {
                let _ = self.0.send(Instant::now());
            }
        }
    }

    let buffer = sys::create_pixel_buffer(1280, 720).expect("allocate NV12");
    sys::fill_test_pattern(&buffer, 0).expect("synthetic picture");
    for codec in [WireCodec::H264, WireCodec::Hevc] {
        for quality in [false, true] {
            let mut ready = Vec::new();
            let mut first = Vec::new();
            for _ in 0..21 {
                let (tx, rx) = std::sync::mpsc::channel();
                let start = Instant::now();
                let encoder = Encoder::start(
                    codec,
                    1280,
                    720,
                    60,
                    8_000_000,
                    quality,
                    DEFAULT_QUALITY_FACTOR,
                    Arc::new(FirstFrame(tx)),
                    MediaTimeline::new(),
                )
                .expect("encoder");
                ready.push(start.elapsed().as_micros());
                encoder.encode(&buffer, 0, sys::monotonic_now_us(), true);
                let frame = rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("first keyframe");
                first.push(frame.duration_since(start).as_micros());
                encoder.finish();
            }
            ready.sort_unstable();
            first.sort_unstable();
            eprintln!(
                "vt codec={codec:?} quality={quality} n=21 ready_p50_us={} first_p50_us={} first_p95_us={}",
                ready[10], first[10], first[19]
            );
        }
    }
}

/// An encoder may be adopted only after the private sample completed. Check
/// the first real image is independently decodable and starts its own clock.
#[cfg(test)]
#[test]
#[ignore = "requires VideoToolbox on a Mac"]
fn prepared_encoder_discards_private_picture_and_starts_with_real_idr() {
    use crate::annexb::annexb_nal_types;
    use crate::encoder::PreparedEncoder;
    use std::time::Instant;
    struct Frames(std::sync::mpsc::Sender<(bool, u64, Vec<u8>)>);
    impl FrameSink for Frames {
        fn on_encoded(&self, frame: EncodedFrame<'_>) {
            let _ = self
                .0
                .send((frame.keyframe, frame.pts_us, frame.data.to_vec()));
        }
    }
    let buffer = sys::create_pixel_buffer(1280, 720).unwrap();
    sys::fill_test_pattern(&buffer, 17).unwrap();
    for codec in [WireCodec::H264, WireCodec::Hevc] {
        let prepared =
            PreparedEncoder::prepare(codec, 1280, 720, 30, 8_000_000, DEFAULT_QUALITY_FACTOR)
                .unwrap();
        let start = Instant::now();
        while !prepared.ready() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let timeline = MediaTimeline::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let encoder = prepared
            .bind(Arc::new(Frames(tx)), Arc::clone(&timeline))
            .unwrap();
        assert!(rx.try_recv().is_err());
        assert_eq!(timeline.base_us(), None);
        encoder.encode(&buffer, 1_000_000, sys::monotonic_now_us(), true);
        let (keyframe, pts, data) = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(keyframe);
        assert_eq!(pts, 0);
        assert_eq!(timeline.base_us(), Some(1_000_000));
        let units = annexb_nal_types(codec, &data);
        for kind in codec.required_parameter_sets() {
            assert!(units.contains(kind));
        }
        match codec {
            WireCodec::H264 => assert!(units.contains(&5)),
            WireCodec::Hevc => assert!(units.contains(&19) || units.contains(&20)),
        }
        encoder.encode(&buffer, 1_033_333, sys::monotonic_now_us(), false);
        assert!(rx.recv_timeout(Duration::from_secs(3)).unwrap().1 > pts);
        encoder.finish();
        assert!(rx.try_recv().is_err());
    }
}
