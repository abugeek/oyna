//! System audio: ScreenCaptureKit buffers in, 20 ms PCM or Opus frames out.
//!
//! The audio half of milestone M3. ScreenCaptureKit delivers 48 kHz stereo float
//! buffers of whatever length it likes; this module cuts them into the 20 ms
//! frames the protocol carries, stamps each one on the session's video timeline
//! (see [`crate::timeline`]), and sends either PCM (OYN1 type 13, encoding 1) or
//! Opus (encoding 2 on the reliable connection, OYN2 datagrams when the session
//! has a UDP sender). The encoding is chosen per session by control 21, exactly
//! like the Windows host, so the viewer's "audio" switch needs no new message.
//!
//! Two things are deliberate:
//!
//! - **Audio runs on its own `SCStream`.** The engine starts audio before it
//!   opens capture and keeps it across a capture restart, so the audio backend
//!   cannot borrow the video stream's buffers without inverting that order.
//! - **No audio is promised unless it flows.** [`MacAudioSource::start`] fails
//!   when macOS has no output device, when ScreenCaptureKit refuses the stream,
//!   and when the stream starts but delivers no sample within
//!   [`FIRST_SAMPLE_TIMEOUT`]. The engine turns a failure into `"audio": false`
//!   and serves the session as it does today.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use oyna_host_engine::{AudioConfig, AudioHandle, AudioOutput, AudioSource};
use oyna_protocol::{self as protocol, AudioMode};
use oyna_transport::AudioFormat;

use crate::displays;
use crate::ffi_audio;
use crate::opus::{self, OpusFrameEncoder};
use crate::sys;
use crate::timeline::MediaTimeline;

/// How long the audio thread waits between stop-flag polls.
const STOP_POLL: Duration = Duration::from_millis(50);
/// How long [`MacAudioSource::start`] waits for the first captured sample.
///
/// ScreenCaptureKit delivers the first buffer a few milliseconds after
/// `startCapture` completes, so this costs a normal session almost nothing.
/// It exists so a stream that starts but captures nothing (no audio route,
/// revoked permission) is reported as unavailable instead of promising audio
/// the viewer will never hear.
const FIRST_SAMPLE_TIMEOUT: Duration = Duration::from_millis(500);
/// How far one captured buffer may sit from where the previous one ended
/// before the timeline restarts, as in the Swift host (40 ms).
const MAX_GAP_US: u64 = 40_000;
/// How far a sample buffer's PTS may sit from the clock at delivery before it
/// is treated as untrustworthy.
const MAX_PTS_SKEW_US: u64 = 250_000;
/// Samples per 20 ms stereo frame, interleaved.
const FRAME_VALUES: usize = opus::FRAME_SAMPLES * 2;
/// How often the audio thread logs a summary line.
const LOG_INTERVAL: Duration = Duration::from_secs(10);
/// How long without an audio sample before the capture stream is restarted.
///
/// ScreenCaptureKit delivers a buffer every ~20 ms, silence included, so a
/// gap this long means the stream died without reporting an error. The
/// stalls this was written for (every ~1.2 s, 2026-11-04) were the host's own
/// leaked block buffers draining ScreenCaptureKit's pool, fixed in
/// `ffi_audio`; this stays as a safety net.
const AUDIO_STALL: Duration = Duration::from_millis(1_500);
/// Minimum time between watchdog restarts, so a silent room does not spin.
const AUDIO_RESTART_INTERVAL: Duration = Duration::from_secs(2);

/// System audio capture for this Mac.
#[derive(Debug)]
pub struct MacAudioSource {
    /// Display whose audio is captured; system audio is machine-wide, but
    /// ScreenCaptureKit needs a content filter.
    display_index: usize,
    /// The timeline video and audio share.
    timeline: Arc<MediaTimeline>,
    /// Whether `opus-rs` works here, probed once.
    opus: OnceLock<bool>,
    /// While set, captured audio is discarded (the menu bar's Pause).
    pause: Option<Arc<AtomicBool>>,
}

impl MacAudioSource {
    /// An audio source whose packets land on `timeline`.
    #[must_use]
    pub fn new(display_index: usize, timeline: Arc<MediaTimeline>) -> Self {
        Self {
            display_index,
            timeline,
            opus: OnceLock::new(),
            pause: None,
        }
    }

    /// Discards captured audio while `pause` is set.
    #[must_use]
    pub fn with_pause(mut self, pause: Option<Arc<AtomicBool>>) -> Self {
        self.pause = pause;
        self
    }
}

impl AudioSource for MacAudioSource {
    fn opus_available(&self) -> bool {
        *self.opus.get_or_init(opus::available)
    }

    fn start_listener(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String> {
        // Never initialize the shared display timeline from an audio-only connection.
        Self::new(self.display_index, MediaTimeline::starting_now())
            .with_pause(self.pause.clone())
            .start(config)
    }

    fn start(&self, config: AudioConfig) -> Result<Box<dyn AudioHandle>, String> {
        if !ffi_audio::has_output_device() {
            return Err("this Mac has no default audio output device to capture".to_owned());
        }
        if let Some(sender) = &config.output.sender
            && config.redundancy > 0
            && let Err(error) = sender.set_audio_redundancy(config.redundancy)
        {
            tracing::warn!(%error, "failed to set audio redundancy");
        }
        let display_id = displays::display_id(self.display_index)?;
        let timeline = Arc::clone(&self.timeline);
        let stop = Arc::clone(&config.stop);
        let bitrate_bps = config.bitrate_bps;
        let pause = self.pause.clone();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("oyna-audio".to_owned())
            .spawn(move || {
                audio_thread(display_id, timeline, config, bitrate_bps, pause, &ready_tx);
            })
            .map_err(|error| format!("start the audio thread: {error}"))?;
        match ready_rx.recv_timeout(FIRST_SAMPLE_TIMEOUT + Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Box::new(MacAudioHandle {
                stop,
                thread: Some(thread),
            })),
            Ok(Err(error)) => {
                if let Err(join) = thread.join() {
                    tracing::debug!(?join, "the audio thread panicked while starting");
                }
                Err(error)
            }
            Err(RecvTimeoutError::Timeout) => {
                stop.store(true, Ordering::Relaxed);
                Err("audio capture initialization timed out".to_owned())
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop.store(true, Ordering::Relaxed);
                Err("the audio thread exited during initialization".to_owned())
            }
        }
    }
}

/// One running audio capture, controlled from the engine thread.
#[derive(Debug)]
pub struct MacAudioHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MacAudioHandle {
    /// Wraps a thread that stops when `stop` is set.
    #[must_use]
    pub(crate) fn new(stop: Arc<AtomicBool>, thread: JoinHandle<()>) -> Self {
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl AudioHandle for MacAudioHandle {
    fn stop(mut self: Box<Self>) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the audio thread panicked");
        }
    }
}

impl Drop for MacAudioHandle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the audio thread panicked");
        }
    }
}

/// Opens the stream, waits for the first sample, then services the stop flag.
// `config` is moved into the thread and read for the whole session.
#[allow(clippy::needless_pass_by_value)]
fn audio_thread(
    display_id: u32,
    timeline: Arc<MediaTimeline>,
    config: AudioConfig,
    bitrate_bps: i32,
    pause: Option<Arc<AtomicBool>>,
    ready: &mpsc::Sender<Result<(), String>>,
) {
    sys::set_user_interactive_qos();
    let pipeline = Arc::new(Mutex::new(AudioPipeline::new(
        &config.output,
        Arc::clone(&config.mode),
        Arc::clone(&timeline),
        bitrate_bps,
        pause.clone(),
    )));
    let (first_tx, first_rx) = mpsc::channel();
    let stats = Arc::new(AudioStats::default());
    let (sample_tx, sample_rx) = mpsc::sync_channel::<(Vec<f32>, u64)>(64);
    let delegate: Arc<dyn sys::CaptureDelegate> = Arc::new(SampleDelegate {
        samples: sample_tx,
        first: Mutex::new(Some(first_tx)),
        stats: Arc::clone(&stats),
        stop: Arc::clone(&config.stop),
        dropped: AtomicU64::new(0),
    });
    let stream = match sys::AudioStream::start(display_id, &delegate) {
        Ok(stream) => stream,
        Err(error) => {
            report_start(ready, Err(error));
            return;
        }
    };
    match first_rx.recv_timeout(FIRST_SAMPLE_TIMEOUT) {
        Ok(()) => {
            let sample_rate = stats.sample_rate.load(Ordering::Relaxed);
            if sample_rate != opus::SAMPLE_RATE {
                // The wire format and the encoder both say 48 kHz; a device that
                // captured at another rate would be sent as noise, so the
                // session advertises audio off instead.
                stream.stop();
                report_start(
                    ready,
                    Err(format!(
                        "ScreenCaptureKit delivered {sample_rate} Hz audio; this host sends 48 kHz only"
                    )),
                );
                return;
            }
            tracing::info!(
                bitrate_bps,
                sample_rate,
                "system audio capturing (ScreenCaptureKit, stereo)"
            );
            report_start(ready, Ok(()));
        }
        Err(error) => {
            stream.stop();
            report_start(
                ready,
                Err(format!(
                    "ScreenCaptureKit started audio capture but delivered no samples within {} ms ({error})",
                    FIRST_SAMPLE_TIMEOUT.as_millis()
                )),
            );
            return;
        }
    }
    let mut stream = Some(stream);
    let mut last_log = Instant::now();
    let mut last_sample = Instant::now();
    let mut last_restart = Instant::now()
        .checked_sub(AUDIO_RESTART_INTERVAL)
        .unwrap_or_else(Instant::now);
    while !config.stop.load(Ordering::Relaxed) {
        let mut received = false;
        match sample_rx.recv_timeout(STOP_POLL) {
            Ok((samples, pts_us)) => {
                received = true;
                if let Ok(mut pipeline) = pipeline.lock() {
                    pipeline.push(&samples, pts_us);
                    while let Ok((samples, pts_us)) = sample_rx.try_recv() {
                        pipeline.push(&samples, pts_us);
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if received {
            last_sample = Instant::now();
        }
        let muted = pause
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed));
        let mode = AudioMode::from_u8(config.mode.load(Ordering::Relaxed));
        if !muted
            && mode != AudioMode::Off
            && (stream.is_none() || last_sample.elapsed() >= AUDIO_STALL)
            && last_restart.elapsed() >= AUDIO_RESTART_INTERVAL
        {
            tracing::warn!(
                silent_ms = last_sample.elapsed().as_millis(),
                "system audio stopped delivering samples; restarting capture"
            );
            if let Some(current) = stream.take() {
                current.stop();
            }
            match sys::AudioStream::start(display_id, &delegate) {
                Ok(restarted) => {
                    stream = Some(restarted);
                    last_sample = Instant::now();
                }
                Err(error) => {
                    tracing::warn!(%error, "could not restart system audio capture");
                }
            }
            last_restart = Instant::now();
        }
        if last_log.elapsed() >= LOG_INTERVAL {
            last_log = Instant::now();
            tracing::debug!(
                audio = stats.queued.load(Ordering::Relaxed),
                screen = stats.screen_buffers.load(Ordering::Relaxed),
                dropped = stats.buffers_dropped.load(Ordering::Relaxed),
                rejected = stats.rejected.load(Ordering::Relaxed),
                "buffers from ScreenCaptureKit"
            );
            if let Ok(mut pipeline) = pipeline.lock() {
                pipeline.log_summary();
            }
        }
    }
    if let Some(stream) = stream {
        stream.stop();
    }
}

/// Hands the start result back to [`MacAudioSource::start`].
///
/// The receiver is gone only when the engine already timed out and returned, so
/// a failed send needs no more than a debug line.
fn report_start(ready: &mpsc::Sender<Result<(), String>>, result: Result<(), String>) {
    if let Err(error) = ready.send(result) {
        tracing::debug!(?error, "audio start result dropped: the session is gone");
    }
}

/// Counters the delegate keeps for the summary line.
#[derive(Debug, Default)]
struct AudioStats {
    /// Sample buffers that were not 32-bit float PCM in a format we send.
    rejected: AtomicU64,
    /// Stream errors ScreenCaptureKit reported.
    errors: AtomicU64,
    /// Rate of the first accepted buffer; the stream is configured for 48 kHz.
    sample_rate: AtomicU32,
    /// Set once a sample buffer's PTS had to be replaced with delivery time.
    pts_fallback: AtomicBool,
    /// Buffers queued for the audio thread.
    queued: AtomicU64,
    /// Buffers dropped because the queue was full.
    buffers_dropped: AtomicU64,
    /// Screen samples the keep-alive output delivered (diagnostic).
    screen_buffers: AtomicU64,
}

/// Receives ScreenCaptureKit's audio buffers and queues them for the audio
/// thread.
///
/// Nothing here encodes: ScreenCaptureKit calls this on its own dispatch queue
/// with a small stack, and the first `opus-rs` encoder build overflowed it
/// (`EXC_BAD_ACCESS` in `MdctLookup::new`, crash report 2026-11-03). The
/// dedicated audio thread owns a normal 2 MiB stack and does the chunking and
/// encoding.
struct SampleDelegate {
    /// Captured buffers, newest last; a full queue drops (counted).
    samples: mpsc::SyncSender<(Vec<f32>, u64)>,
    /// Signalled once, when the first usable sample arrives.
    first: Mutex<Option<mpsc::Sender<()>>>,
    stats: Arc<AudioStats>,
    /// The session's stop flag. A delegate that outlives a failed start (the
    /// engine gave up waiting) must not keep feeding a closed session.
    stop: Arc<AtomicBool>,
    /// Buffers dropped because the audio thread was not keeping up.
    dropped: AtomicU64,
}

impl sys::CaptureDelegate for SampleDelegate {
    fn sample(&self, kind: sys::SCStreamOutputType, sample: &sys::CMSampleBuffer) {
        if kind != sys::SCStreamOutputType::Audio {
            self.stats.screen_buffers.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if self.stop.load(Ordering::Relaxed) {
            return;
        }
        let Some(audio) = ffi_audio::audio_sample(sample) else {
            let rejected = self.stats.rejected.fetch_add(1, Ordering::Relaxed);
            if rejected == 0 || rejected.is_multiple_of(500) {
                tracing::warn!(
                    rejected = rejected + 1,
                    "audio buffer not 32-bit float PCM; dropped"
                );
            }
            return;
        };
        self.stats
            .sample_rate
            .store(audio.sample_rate, Ordering::Relaxed);
        // ScreenCaptureKit stamps audio on the host clock, the same clock as the
        // video sample buffers. A timestamp that is not on that clock (zero, or
        // a driver anachronism) would place the packet minutes away from the
        // picture, so it falls back to the clock reading at delivery, as the
        // Windows host does with a bad QPC render time.
        let now_us = sys::monotonic_now_us();
        let sample_pts_us = sys::sample_pts_us(sample);
        let pts_us = if sample_pts_us.abs_diff(now_us) <= MAX_PTS_SKEW_US {
            sample_pts_us
        } else {
            if !self.stats.pts_fallback.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    sample_pts_us,
                    now_us,
                    "audio sample timestamp is off the host clock; using delivery time"
                );
            }
            now_us
        };
        if let Ok(mut first) = self.first.lock()
            && let Some(sender) = first.take()
            && let Err(error) = sender.send(())
        {
            tracing::debug!(
                ?error,
                "first-sample signal dropped: the audio thread is gone"
            );
        }
        if self.samples.try_send((audio.interleaved, pts_us)).is_err() {
            self.stats.buffers_dropped.fetch_add(1, Ordering::Relaxed);
            let dropped = self.dropped.fetch_add(1, Ordering::Relaxed);
            if dropped == 0 || dropped.is_multiple_of(500) {
                tracing::warn!(
                    dropped = dropped + 1,
                    "audio buffer dropped: the audio thread is behind"
                );
            }
        } else {
            self.stats.queued.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn stopped(&self, message: &str) {
        self.stats.errors.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(message, "audio capture stopped with an error");
    }
}

/// Turns captured float buffers into protocol packets.
///
/// Everything here is deterministic given the buffers pushed in, which is what
/// lets the unit tests drive it with a tone and no Mac.
pub(crate) struct AudioPipeline {
    output: AudioOutput,
    mode: Arc<AtomicU8>,
    timeline: Arc<MediaTimeline>,
    fifo: SampleFifo,
    /// The frame being assembled, reused every 20 ms.
    pcm: PcmFrame,
    /// The PCM body of one packet, reused every 20 ms.
    bytes_out: Vec<u8>,
    opus: OpusStream,
    last_mode: AudioMode,
    frames: u64,
    bytes: u64,
    dropped: u64,
    opus_errors: u64,
    /// Samples dropped because no video frame has fixed the timeline yet.
    untimed: u64,
    /// While set, packets are discarded (pause), never queued.
    pause: Option<Arc<AtomicBool>>,
    last_summary: Instant,
}

impl AudioPipeline {
    /// A pipeline for one session.
    pub(crate) fn new(
        output: &AudioOutput,
        mode: Arc<AtomicU8>,
        timeline: Arc<MediaTimeline>,
        bitrate_bps: i32,
        pause: Option<Arc<AtomicBool>>,
    ) -> Self {
        Self {
            output: AudioOutput {
                packet_tx: output.packet_tx.clone(),
                sender: output.sender.clone(),
            },
            mode,
            timeline,
            fifo: SampleFifo::default(),
            pcm: PcmFrame {
                samples: Vec::with_capacity(FRAME_VALUES),
            },
            bytes_out: Vec::with_capacity(FRAME_VALUES * 2),
            opus: OpusStream::new(bitrate_bps),
            last_mode: AudioMode::Off,
            frames: 0,
            bytes: 0,
            dropped: 0,
            opus_errors: 0,
            untimed: 0,
            last_summary: Instant::now(),
            pause,
        }
    }

    /// The mode control 21 last set.
    fn current_mode(&self) -> AudioMode {
        AudioMode::from_u8(self.mode.load(Ordering::Relaxed))
    }

    /// Queues one captured buffer and sends every complete 20 ms frame.
    pub(crate) fn push(&mut self, samples: &[f32], pts_us: u64) {
        if samples.is_empty() {
            return;
        }
        if self
            .pause
            .as_ref()
            .is_some_and(|pause| pause.load(Ordering::Relaxed))
        {
            // Drop at the source so unmuting does not replay stale sound.
            self.dropped = self
                .dropped
                .saturating_add(u64::try_from(samples.len() / 2).unwrap_or(u64::MAX));
            return;
        }
        let mode = self.current_mode();
        if mode != self.last_mode {
            // A new encoding starts from fresh encoder state.
            self.opus.reset();
            self.last_mode = mode;
        }
        if mode == AudioMode::Off {
            // Muting discards audio rather than building a backlog that would
            // replay stale sound on unmute.
            self.fifo.clear();
            return;
        }
        self.fifo.push(pts_us, samples);
        while let Some(frame_pts_us) = self.fifo.pop_frame(&mut self.pcm) {
            self.emit(frame_pts_us, mode);
        }
    }

    /// Sends one 20 ms frame in the negotiated encoding.
    fn emit(&mut self, pts_us: u64, mode: AudioMode) {
        let Some(pts) = self.timeline.rebase(pts_us) else {
            // Video has not fixed the timeline yet; a packet stamped against a
            // different origin would be scheduled where the viewer never plays.
            self.untimed = self.untimed.saturating_add(1);
            if self.untimed == 1 {
                tracing::debug!("audio dropped until the first video frame sets the timeline");
            }
            return;
        };
        let (sent, payload_bytes) = if mode == AudioMode::Opus {
            match self.opus.encode(&self.pcm) {
                Some(Ok(packet)) => (send_opus(&self.output, pts, &packet), packet.len()),
                Some(Err(error)) => {
                    self.opus_errors = self.opus_errors.saturating_add(1);
                    if self.opus_errors == 1 || self.opus_errors.is_multiple_of(100) {
                        tracing::warn!(%error, opus_errors = self.opus_errors, "Opus frame dropped");
                    }
                    // A failed encoder is rebuilt on the next frame.
                    self.opus.reset();
                    (false, 0)
                }
                None => (false, 0),
            }
        } else {
            pcm_le_bytes(&mut self.bytes_out, &self.pcm);
            let sent = self
                .output
                .packet_tx
                .try_send(protocol::audio_packet(
                    pts,
                    opus::SAMPLE_RATE,
                    opus::CHANNELS,
                    &self.bytes_out,
                ))
                .is_ok();
            (sent, self.bytes_out.len())
        };
        if sent {
            self.frames = self.frames.saturating_add(1);
            self.bytes = self
                .bytes
                .saturating_add(u64::try_from(payload_bytes).unwrap_or(0));
        } else {
            self.dropped = self.dropped.saturating_add(1);
            if self.dropped == 1 || self.dropped.is_multiple_of(100) {
                tracing::warn!(dropped = self.dropped, "audio frames dropped by the writer");
            }
        }
    }

    /// Writes the periodic summary line the Windows host also logs.
    pub(crate) fn log_summary(&mut self) {
        let elapsed_ms = u64::try_from(self.last_summary.elapsed().as_millis())
            .unwrap_or(1)
            .max(1);
        // Bits per millisecond is kilobits per second.
        let kbps = self.bytes.saturating_mul(8) / elapsed_ms;
        tracing::info!(
            mode = self.current_mode().name(),
            frames = self.frames,
            kbps,
            dropped = self.dropped,
            opus_errors = self.opus_errors,
            untimed = self.untimed,
            "system audio"
        );
        self.frames = 0;
        self.bytes = 0;
        self.last_summary = Instant::now();
    }
}

/// One 20 ms frame of interleaved stereo PCM16.
pub(crate) struct PcmFrame {
    /// Interleaved L/R samples.
    pub(crate) samples: Vec<i16>,
}

/// Re-chunks sample buffers into 20 ms frames on one continuous timeline.
#[derive(Debug, Default)]
pub(crate) struct SampleFifo {
    samples: Vec<f32>,
    start_pts_us: u64,
    started: bool,
}

impl SampleFifo {
    fn clear(&mut self) {
        self.samples.clear();
        self.started = false;
    }

    /// Appends one buffer, restarting the timeline when it does not continue
    /// the last one (a capture gap, or the first buffer).
    pub(crate) fn push(&mut self, pts_us: u64, samples: &[f32]) {
        let frames = self.samples.len() / 2;
        let expected = self
            .start_pts_us
            .saturating_add(frames as u64 * 1_000_000 / u64::from(opus::SAMPLE_RATE));
        if !self.started || pts_us.abs_diff(expected) > MAX_GAP_US {
            self.samples.clear();
            self.start_pts_us = pts_us;
            self.started = true;
        }
        self.samples.extend_from_slice(samples);
    }

    /// Takes one complete 20 ms frame, with the PTS of its first sample.
    pub(crate) fn pop_frame(&mut self, out: &mut PcmFrame) -> Option<u64> {
        if self.samples.len() < FRAME_VALUES {
            return None;
        }
        out.samples.clear();
        out.samples
            .extend(self.samples.drain(..FRAME_VALUES).map(to_i16));
        let pts_us = self.start_pts_us;
        self.start_pts_us = self
            .start_pts_us
            .saturating_add(u64::from(opus::FRAME_DURATION_US));
        Some(pts_us)
    }
}

/// Float in [-1, 1] to signed 16-bit, rounded like the Swift host.
fn to_i16(value: f32) -> i16 {
    let clamped = value.clamp(-1.0, 1.0);
    let scaled = (clamped * 32_767.0).round();
    if scaled <= -32_768.0 {
        i16::MIN
    } else if scaled >= 32_767.0 {
        i16::MAX
    } else {
        // The range was just checked, so the cast is exact. A NaN input maps to
        // zero here, which is the saturating cast's documented behaviour.
        #[allow(clippy::cast_possible_truncation)]
        let sample = scaled as i16;
        sample
    }
}

/// The PCM body of one audio packet: little-endian `i16`, as the wire says.
fn pcm_le_bytes(out: &mut Vec<u8>, samples: &PcmFrame) {
    out.clear();
    out.reserve(samples.samples.len() * 2);
    for sample in &samples.samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
}

/// Sends one Opus packet: OYN2 when the session has a UDP sender, else OYN1.
fn send_opus(output: &AudioOutput, pts_us: u64, packet: &[u8]) -> bool {
    if let Some(sender) = &output.sender {
        let format = AudioFormat {
            sample_rate: opus::SAMPLE_RATE,
            channels: opus::CHANNELS,
            frame_duration_us: opus::FRAME_DURATION_US,
        };
        return sender.send_audio(packet, pts_us, format).is_ok();
    }
    output
        .packet_tx
        .try_send(protocol::opus_audio_packet(
            pts_us,
            opus::SAMPLE_RATE,
            opus::CHANNELS,
            u16::try_from(opus::FRAME_SAMPLES).unwrap_or(960),
            &[packet],
        ))
        .is_ok()
}

/// Per-stream Opus state.
#[derive(Debug)]
struct OpusStream {
    encoder: Option<OpusFrameEncoder>,
    /// Encoder creation failed; this session sends PCM instead.
    failed: bool,
    bitrate_bps: i32,
}

impl OpusStream {
    fn new(bitrate_bps: i32) -> Self {
        Self {
            encoder: None,
            failed: false,
            bitrate_bps,
        }
    }

    /// Encodes one frame; `None` means "do not send anything this frame".
    fn encode(&mut self, pcm: &PcmFrame) -> Option<Result<Vec<u8>, String>> {
        if self.failed {
            return None;
        }
        if self.encoder.is_none() {
            match OpusFrameEncoder::new(self.bitrate_bps) {
                Ok(encoder) => self.encoder = Some(encoder),
                Err(error) => {
                    tracing::error!(%error, "Opus encoder unavailable; this session sends no audio");
                    self.failed = true;
                    return None;
                }
            }
        }
        self.encoder
            .as_mut()
            .map(|encoder| encoder.encode(&pcm.samples))
    }

    /// A new stream starts from fresh encoder state.
    fn reset(&mut self) {
        self.encoder = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::cast_precision_loss)]
mod tests {
    use super::*;

    /// A 440 Hz stereo tone, `frames` sample pairs, as floats.
    fn tone(frames: usize, start_frame: usize) -> Vec<f32> {
        (0..frames)
            .flat_map(|index| {
                let t = (start_frame + index) as f32 / 48_000.0;
                let value = 0.3 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
                [value, value]
            })
            .collect()
    }

    fn pipeline(output: &AudioOutput) -> AudioPipeline {
        AudioPipeline::new(
            output,
            Arc::new(AtomicU8::new(AudioMode::Off as u8)),
            MediaTimeline::with_base(1_000),
            192_000,
            None,
        )
    }

    /// The engine's side: a queue the pipeline sends packets into.
    fn output() -> (AudioOutput, tokio::sync::mpsc::Receiver<Vec<u8>>) {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        (
            AudioOutput {
                packet_tx: tx,
                sender: None,
            },
            rx,
        )
    }

    #[test]
    fn a_jittered_buffer_needs_a_full_frame_before_it_emits() {
        let (output, mut rx) = output();
        let mut pipeline = pipeline(&output);
        pipeline.mode.store(AudioMode::Pcm as u8, Ordering::Relaxed);
        // 1000 frames is one 20 ms frame plus 40 left over.
        pipeline.push(&tone(1_000, 0), 1_000);
        let packet = rx.try_recv().expect("one 20 ms packet");
        assert_eq!(
            packet.len(),
            protocol::HEADER_SIZE + protocol::AUDIO_HEADER_SIZE + 3_840
        );
        assert!(rx.try_recv().is_err(), "40 leftover frames make no packet");
        // The next 920 frames complete the second packet.
        pipeline.push(&tone(920, 1_000), 1_000 + 1_000 * 1_000_000 / 48_000);
        assert!(rx.try_recv().is_ok(), "the leftover frames were kept");
    }

    #[test]
    fn pts_advances_by_20_ms_and_follows_the_video_timeline() {
        let (output, mut rx) = output();
        let mut pipeline = pipeline(&output);
        pipeline.mode.store(AudioMode::Pcm as u8, Ordering::Relaxed);
        for buffer in 0..3 {
            let frames = 960;
            let pts = 1_000 + buffer as u64 * 20_000;
            pipeline.push(&tone(frames, buffer * frames), pts);
        }
        let mut pts = Vec::new();
        while let Ok(packet) = rx.try_recv() {
            let header = protocol::AudioHeader::decode(&packet[protocol::HEADER_SIZE..])
                .expect("audio header");
            assert_eq!(header.sample_rate, 48_000);
            assert_eq!(header.channels, 2);
            assert_eq!(header.encoding, protocol::AUDIO_ENCODING_PCM);
            pts.push(header.pts_us);
        }
        // The timeline base was 1_000, so the first packet is PTS 0 on the
        // video timeline and the rest are 20 ms apart.
        assert_eq!(pts, [0, 20_000, 40_000]);
    }

    #[test]
    fn the_tone_survives_the_float_to_pcm_conversion() {
        let (output, mut rx) = output();
        let mut pipeline = pipeline(&output);
        pipeline.mode.store(AudioMode::Pcm as u8, Ordering::Relaxed);
        pipeline.push(&tone(960, 0), 1_000);
        let packet = rx.try_recv().expect("packet");
        let body = &packet[protocol::HEADER_SIZE + protocol::AUDIO_HEADER_SIZE..];
        let samples: Vec<i16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect();
        assert_eq!(samples.len(), FRAME_VALUES);
        let peak = samples
            .iter()
            .map(|sample| sample.unsigned_abs())
            .max()
            .unwrap();
        // 0.3 of full scale is about 9_830.
        assert!((9_000..=10_500).contains(&peak), "peak {peak}");
        // Both channels carry the same tone.
        assert_eq!(samples[0], samples[1]);
    }

    #[test]
    fn muting_discards_instead_of_replaying() {
        let (output, mut rx) = output();
        let mut pipeline = pipeline(&output);
        pipeline.mode.store(AudioMode::Pcm as u8, Ordering::Relaxed);
        pipeline.push(&tone(480, 0), 1_000);
        pipeline.mode.store(AudioMode::Off as u8, Ordering::Relaxed);
        pipeline.push(&tone(480, 480), 11_000);
        assert!(rx.try_recv().is_err(), "nothing is sent while muted");
        // Unmuting starts a fresh frame at the live edge, not a stale replay.
        pipeline.mode.store(AudioMode::Pcm as u8, Ordering::Relaxed);
        pipeline.push(&tone(960, 960), 20_000);
        let packet = rx.try_recv().expect("packet after unmute");
        let header =
            protocol::AudioHeader::decode(&packet[protocol::HEADER_SIZE..]).expect("header");
        assert_eq!(header.pts_us, 19_000);
    }

    #[test]
    fn a_capture_gap_restarts_the_timeline() {
        let mut fifo = SampleFifo::default();
        let mut frame = PcmFrame {
            samples: Vec::new(),
        };
        fifo.push(5_000, &tone(960, 0));
        assert_eq!(fifo.pop_frame(&mut frame), Some(5_000));
        // 500 ms later: ScreenCaptureKit was not delivering. The next frame is
        // stamped where it really is, not 20 ms after the stale one.
        fifo.push(505_000, &tone(960, 960));
        assert_eq!(fifo.pop_frame(&mut frame), Some(505_000));
    }

    #[test]
    fn audio_is_dropped_until_video_sets_the_timeline() {
        let (output, mut rx) = output();
        let mut pipeline = AudioPipeline::new(
            &output,
            Arc::new(AtomicU8::new(AudioMode::Pcm as u8)),
            MediaTimeline::new(),
            192_000,
            None,
        );
        pipeline.push(&tone(960, 0), 7_000);
        assert!(rx.try_recv().is_err(), "no origin yet, so no packet");
        assert_eq!(pipeline.untimed, 1);
    }

    #[test]
    fn pause_discards_samples_and_resumes_without_a_backlog() {
        let (output, mut rx) = output();
        let pause = Arc::new(AtomicBool::new(true));
        let mut pipeline = AudioPipeline::new(
            &output,
            Arc::new(AtomicU8::new(AudioMode::Pcm as u8)),
            MediaTimeline::with_base(0),
            192_000,
            Some(Arc::clone(&pause)),
        );
        pipeline.push(&tone(960, 0), 1_000);
        assert!(rx.try_recv().is_err(), "paused audio is not queued");
        assert!(pipeline.dropped > 0, "the samples are counted as dropped");

        pause.store(false, Ordering::Relaxed);
        pipeline.push(&tone(960, 960), 21_000);
        let packet = rx.try_recv().expect("audio resumes after unpause");
        assert!(
            protocol::AudioHeader::decode(&packet[protocol::HEADER_SIZE..]).is_ok(),
            "the resumed packet is a real audio frame"
        );
    }

    #[test]
    fn conversion_clamps_instead_of_wrapping() {
        assert_eq!(to_i16(2.0), i16::MAX);
        // Full negative scale is -32_767, as in the Swift host: it scales by
        // 32_767 and only clamps to i16::MIN for values that round past it.
        assert_eq!(to_i16(-2.0), -32_767);
        assert_eq!(to_i16(0.0), 0);
        assert_eq!(to_i16(f32::NAN), 0);
    }
}
