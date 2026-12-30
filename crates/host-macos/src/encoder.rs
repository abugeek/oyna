//! The VideoToolbox encoder, and the access-unit assembly the engine receives.
//!
//! A port of `VideoEncoder` in the Swift host: the same encoder specifications,
//! the same constant-quality rate control with VBR fallback, the same keyframe
//! policy, and the same Annex-B layout with the parameter sets repeated in
//! front of every keyframe.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use oyna_host_engine::{EncodedFrame, FrameSink};

use crate::annexb::{self, ParameterSetCache, WireCodec};
use crate::sys::{self, VtEncoder};
use crate::timeline::MediaTimeline;

mod recovery;
pub(crate) use recovery::OpeningRecovery;

/// How the encoder spends the negotiated bitrate.
///
/// `Quality` is the default: constant visual quality with the negotiated
/// bitrate as a hard ceiling. `Vbr` is the predictable-average mode, useful for
/// links where a steady bitrate matters more than spending bits where the eye
/// notices them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateControl {
    /// Constant quality with the negotiated bitrate as a ceiling.
    Quality,
    /// Predictable average bitrate with a VBV ceiling.
    Vbr,
}

/// The constant-quality factor the Swift host uses when the viewer does not ask
/// for one.
pub const DEFAULT_QUALITY_FACTOR: f64 = 0.72;

/// How many recently encoded PTS values keep their capture timestamp.
///
/// The Swift encoder keeps the same bound: VideoToolbox may hold a few frames,
/// and the map is cleared when it grows past this to stay bounded.
const CAPTURE_HOST_HISTORY: usize = 32;

/// A still-screen wake can ask for the exact PTS already being encoded.
/// Avoid submitting that image twice or replacing its original capture
/// timestamp. A missing callback must not permanently suppress a retry.
#[derive(Default)]
struct OpeningPicture {
    submitted: OnceLock<(u64, u64)>,
    delivered: AtomicBool,
    recovery_pts: OnceLock<u64>,
    closed: AtomicBool,
}

impl OpeningPicture {
    fn pending(&self, pts_us: u64, now_us: u64) -> bool {
        !self.delivered.load(Ordering::Relaxed)
            && self.submitted.get().is_some_and(|&(pts, captured)| {
                pts == pts_us && now_us.saturating_sub(captured) < 80_000
            })
    }
}

/// Turns encoded sample buffers into Annex-B access units for the engine.
pub struct EncoderCallback {
    opening: OpeningPicture,
    sink: Arc<dyn FrameSink>,
    codec: WireCodec,
    /// Last parameter sets seen, used to repair a keyframe that arrives without
    /// them (a fresh session can report one before its configuration is set).
    parameter_sets: Mutex<ParameterSetCache>,
    /// The media timeline; the first encoded frame fixes its origin, and the
    /// audio thread rebases onto the same value.
    timeline: Arc<MediaTimeline>,
    /// Capture timestamp per PTS, so `capture_host_us` survives the encoder's
    /// internal reordering even though no frame reordering is allowed.
    capture_host_by_pts: Mutex<HashMap<u64, u64>>,
    /// Reused Annex-B buffer: steady-state encoding allocates nothing.
    buffer: Mutex<Vec<u8>>,
}

impl std::fmt::Debug for EncoderCallback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EncoderCallback")
            .field("codec", &self.codec)
            .finish_non_exhaustive()
    }
}

impl EncoderCallback {
    /// A callback that forwards to `sink` for `codec`, fixing `timeline`.
    #[must_use]
    pub fn new(sink: Arc<dyn FrameSink>, codec: WireCodec, timeline: Arc<MediaTimeline>) -> Self {
        Self {
            opening: OpeningPicture::default(),
            sink,
            codec,
            parameter_sets: Mutex::new(ParameterSetCache::new()),
            timeline,
            capture_host_by_pts: Mutex::new(HashMap::new()),
            buffer: Mutex::new(Vec::new()),
        }
    }

    /// Records the capture timestamp for a PTS about to be encoded.
    fn note_capture_host(&self, pts_us: u64, capture_host_us: u64) {
        let Ok(mut map) = self.capture_host_by_pts.lock() else {
            return;
        };
        map.insert(pts_us, capture_host_us);
        if map.len() > CAPTURE_HOST_HISTORY {
            map.clear();
        }
    }

    /// Takes (or fabricates) the capture timestamp for a completed frame.
    fn take_capture_host(&self, pts_us: u64) -> u64 {
        self.capture_host_by_pts
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&pts_us))
            .unwrap_or_else(sys::monotonic_now_us)
    }

    /// The stream timeline value for one encoded frame.
    ///
    /// The first frame becomes PTS 0 and fixes the timeline the audio thread
    /// stamps against.
    fn stream_pts(&self, pts_us: u64) -> u64 {
        self.timeline.rebase_or_init(pts_us)
    }
}

impl sys::VtOutput for EncoderCallback {
    fn on_sample(&self, sample: &sys::CMSampleBuffer) {
        // Measure entry before reading the sample or taking assembly locks.
        let callback =
            (!self.opening.delivered.load(Ordering::Relaxed)).then(sys::monotonic_now_us);
        let keyframe = sys::is_keyframe(sample);
        let Some(encoded) = sys::encoded_sample(sample, self.codec, keyframe) else {
            return;
        };

        // Repair, then remember: a keyframe that arrives without its parameter
        // sets borrows the last ones this session saw.
        let prefix = if keyframe {
            let Ok(mut cache) = self.parameter_sets.lock() else {
                return;
            };
            let sets: Vec<&[u8]> = encoded.parameter_sets.iter().map(Vec::as_slice).collect();
            cache.observe(self.codec, &sets);
            cache.repair(self.codec, &sets)
        } else {
            Vec::new()
        };
        let all: Vec<&[u8]> = encoded.parameter_sets.iter().map(Vec::as_slice).collect();
        let combined;
        let sets: &[&[u8]] = if prefix.is_empty() {
            &all
        } else {
            combined = prefix
                .iter()
                .map(Vec::as_slice)
                .chain(all.iter().copied())
                .collect::<Vec<_>>();
            &combined
        };

        let payload = encoded.payload();
        let units = annexb::avcc_nal_ranges(payload, encoded.length_size);
        let Ok(mut buffer) = self.buffer.lock() else {
            return;
        };
        // A software IDR is independent of the hardware reference chain.
        // Always restart that chain with its own IDR and parameter sets.
        let mut pts_us = encoded.pts_us;
        if callback.is_some()
            && let Some(&previous) = self.opening.recovery_pts.get()
            && !self.opening.delivered.load(Ordering::Relaxed)
        {
            if !keyframe || !recovery::independent_idr(sets, &units, payload) {
                return;
            }
            // The primary IDR can describe the very same capture. Keep its
            // timestamp distinct from the IDR and its bounded refreshes.
            pts_us = pts_us.max(previous.saturating_add(recovery::PRIMARY_OFFSET));
        }
        buffer.clear();
        annexb::write_access_unit(&mut buffer, sets, &units, payload);

        let capture_host_us = self.take_capture_host(encoded.pts_us);
        let frame = EncodedFrame {
            data: &buffer,
            keyframe,
            pts_us: self.stream_pts(pts_us),
            capture_host_us,
            send_host_us: sys::monotonic_now_us(),
        };
        let first = callback.is_some()
            && keyframe
            && !buffer.is_empty()
            && !self.opening.delivered.swap(true, Ordering::Relaxed);
        let end = frame.send_host_us;
        self.sink.on_encoded(frame);
        if first && let Some(at) = callback {
            tracing::info!(
                callback_us = at.saturating_sub(capture_host_us),
                assembly_us = end.saturating_sub(at),
                "oyna_vt_output"
            );
        }
    }
}

/// Initialize the hardware service once. The session is immediately
/// invalidated on drop and never submits a frame.
pub(crate) fn prepare_hardware() {
    struct UnusedOutput;
    impl sys::VtOutput for UnusedOutput {
        fn on_sample(&self, _: &sys::CMSampleBuffer) {}
    }
    let started = std::time::Instant::now();
    match VtEncoder::create(
        WireCodec::H264,
        640,
        360,
        30,
        2_000,
        RateControl::Quality,
        DEFAULT_QUALITY_FACTOR,
        Arc::new(UnusedOutput),
    ) {
        Ok(encoder) => {
            drop(encoder);
            tracing::info!(
                warmup_us = started.elapsed().as_micros() as u64,
                "VideoToolbox warmed"
            );
        }
        Err(error) => tracing::debug!(%error, "VideoToolbox warmup unavailable"),
    }
}

/// A fresh session has no media sink or timeline until its synthetic
/// keyframe has been discarded. No previous viewer's encoder is reused.
#[derive(Default)]
struct UnboundOutput {
    ready: AtomicBool,
    target: OnceLock<Arc<EncoderCallback>>,
}

impl sys::VtOutput for UnboundOutput {
    fn on_sample(&self, sample: &sys::CMSampleBuffer) {
        if let Some(target) = self.target.get() {
            target.on_sample(sample);
        } else if sys::is_keyframe(sample) {
            self.ready.store(true, Ordering::Release);
        }
    }
}

pub(crate) struct PreparedEncoder {
    encoder: VtEncoder,
    output: Arc<UnboundOutput>,
    codec: WireCodec,
}

impl PreparedEncoder {
    pub(crate) fn prepare(
        codec: WireCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        quality_factor: f64,
    ) -> Option<Self> {
        let output = Arc::new(UnboundOutput::default());
        let encoder = VtEncoder::create(
            codec,
            width,
            height,
            fps,
            bitrate_bps / 1000,
            RateControl::Quality,
            quality_factor,
            output.clone(),
        )
        .ok()?;
        let buffer = sys::create_pixel_buffer(width as usize, height as usize).ok()?;
        sys::fill_test_pattern(&buffer, 0).ok()?;
        // Real timestamps are nonnegative, including a still with no clock.
        encoder.encode(&buffer, -1, true).ok()?;
        Some(Self {
            encoder,
            output,
            codec,
        })
    }

    pub(crate) fn ready(&self) -> bool {
        self.output.ready.load(Ordering::Acquire)
    }

    pub(crate) fn bind(
        self,
        sink: Arc<dyn FrameSink>,
        timeline: Arc<MediaTimeline>,
    ) -> Option<Encoder> {
        if !self.ready() {
            return None;
        }
        let callback = Arc::new(EncoderCallback::new(sink, self.codec, timeline));
        self.output.target.set(callback.clone()).ok()?;
        Some(Encoder {
            session: Mutex::new(self.encoder),
            callback,
            recovery: None,
        })
    }
}

/// One encoder session plus its callback.
pub(crate) struct Encoder {
    session: Mutex<VtEncoder>,
    callback: Arc<EncoderCallback>,
    pub(crate) recovery: Option<OpeningRecovery>,
}

impl Encoder {
    /// Creates the encoder for one session.
    ///
    /// # Errors
    ///
    /// A message when VideoToolbox cannot create a session for `codec`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start(
        codec: WireCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        quality: bool,
        quality_factor: f64,
        sink: Arc<dyn FrameSink>,
        timeline: Arc<MediaTimeline>,
    ) -> Result<Self, String> {
        let callback = Arc::new(EncoderCallback::new(sink, codec, timeline));
        let encoder = VtEncoder::create(
            codec,
            width,
            height,
            fps,
            bitrate_bps / 1000,
            rate_control(quality),
            quality_factor,
            callback.clone(),
        )?;
        Ok(Self {
            session: Mutex::new(encoder),
            callback,
            recovery: None,
        })
    }

    /// Encodes one captured buffer.
    pub(crate) fn encode(
        &self,
        buffer: &sys::CapturedBuffer,
        pts_us: u64,
        capture_host_us: u64,
        force_keyframe: bool,
    ) {
        self.callback.note_capture_host(pts_us, capture_host_us);
        let Ok(encoder) = self.session.lock() else {
            return;
        };
        if let Err(status) = encoder.encode(
            buffer,
            i64::try_from(pts_us).unwrap_or(i64::MAX),
            force_keyframe,
        ) {
            tracing::warn!(status, "VideoToolbox rejected a frame");
            return;
        }
        // Compare the synchronous part with capture-to-output time. An
        // asynchronous encoder can accept a picture long before delivery.
        self.callback.opening.submitted.get_or_init(|| {
            let submit_us = sys::monotonic_now_us().saturating_sub(capture_host_us);
            tracing::info!(submit_us, "oyna_vt_startup");
            if let Some(recovery) = &self.recovery {
                recovery.arm(&self.callback, buffer, pts_us, capture_host_us);
            }
            (pts_us, capture_host_us)
        });
    }

    pub(crate) fn has_keyframe(&self) -> bool {
        self.callback.opening.delivered.load(Ordering::Relaxed)
    }

    pub(crate) fn opening_pending(&self, pts_us: u64, now_us: u64) -> bool {
        self.callback.opening.pending(pts_us, now_us)
    }

    /// Latches a new bitrate; the caller requests a keyframe separately.
    pub(crate) fn set_bitrate_bps(&self, bitrate_bps: u32) {
        if let Ok(encoder) = self.session.lock() {
            encoder.set_bitrate(bitrate_bps / 1000);
        }
    }

    /// Flushes buffered frames and releases the session.
    pub(crate) fn finish(&self) {
        self.callback.opening.closed.store(true, Ordering::Release);
        if let Ok(mut encoder) = self.session.lock() {
            encoder.finish();
        }
        // Serialize with a recovery that had already entered the sink.
        if self.recovery.is_some() {
            drop(self.callback.buffer.lock());
        }
    }
}

/// The highest frame rate a session keeps constant-quality rate control at.
pub(crate) const QUALITY_MAX_FPS: u32 = 60;

/// Whether a session asking for constant quality gets it at `fps`.
///
/// VideoToolbox's low-latency encoder rejects `ConstantQualityFactor`, so
/// quality mode runs on the plain hardware encoder, which holds some frames
/// back. Measured on an M4 with frames paced in real time (2026-11-16,
/// encode p50 / p90 in ms): 1440p120 H.264 quality 9.0 / 23.7 against
/// low-latency VBR 8.8 / 9.2, and HEVC 5.5 / 18.5 against 9.8 / 10.2. At
/// 1080p60 both stay inside one frame interval (H.264 quality 5.5 / 10.9,
/// VBR 7.3 / 7.6), so quality mode keeps its sharper text there.
pub(crate) fn constant_quality_for(quality: bool, fps: u32) -> bool {
    quality && fps <= QUALITY_MAX_FPS
}

/// The rate control the Swift host uses for a `--rc` choice.
fn rate_control(quality: bool) -> RateControl {
    if quality {
        RateControl::Quality
    } else {
        RateControl::Vbr
    }
}

#[cfg(test)]
mod tests {
    use super::{QUALITY_MAX_FPS, constant_quality_for};

    #[test]
    fn only_the_same_pending_opening_picture_is_coalesced() {
        let opening = super::OpeningPicture::default();
        assert!(!opening.pending(42, 1_000));
        opening.submitted.set((42, 1_000)).unwrap();
        assert!(!opening.pending(43, 1_001));
        assert!(opening.pending(42, 80_999));
        assert!(!opening.pending(42, 81_000));
        opening.delivered.store(true, super::Ordering::Relaxed);
        assert!(!opening.pending(42, 1_001));
    }

    #[test]
    fn quality_is_kept_up_to_sixty_fps() {
        assert!(constant_quality_for(true, 30));
        assert!(constant_quality_for(true, QUALITY_MAX_FPS));
    }

    #[test]
    fn high_frame_rates_use_the_low_latency_encoder() {
        assert!(!constant_quality_for(true, QUALITY_MAX_FPS + 1));
        assert!(!constant_quality_for(true, 120));
        assert!(!constant_quality_for(true, 144));
    }

    #[test]
    fn vbr_stays_vbr_at_any_frame_rate() {
        assert!(!constant_quality_for(false, 30));
        assert!(!constant_quality_for(false, 120));
    }
}
