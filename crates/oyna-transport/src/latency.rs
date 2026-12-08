//! Sampled per-frame latency accounting shared by the host and the viewer.
//!
//! A frame is identified by its OYN1 presentation timestamp (`pts_us`, see
//! `docs/design/latency-budget.md`). Measurement is split in two:
//!
//! * [`Sampler`] decides which frames get an expensive `tracing` event. The
//!   unsampled path is one relaxed atomic increment and a modulus, so it does
//!   not allocate, lock, or touch a clock.
//! * [`LatencyWindow`] keeps fixed-size log-bucket histograms per stage. It is
//!   updated only for sampled frames and is rotated once per second, so the
//!   percentiles are bounded work even on a 240 fps stream.
//!
//! The histograms never grow. A value is counted in a bucket covering up to
//! ~12.5 % of its own size; p50/p95/p99 report the bucket's upper bound, which
//! is accurate enough for a latency budget and keeps the snapshot `Copy`.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// Default sampling interval: one traced frame in 60.
pub const DEFAULT_SAMPLE_INTERVAL: u32 = 60;

/// Number of log-spaced buckets. Covers 1 µs through ~67 s.
const BUCKET_COUNT: usize = 192;

/// Number of stages in [`Stage::ALL`].
pub const STAGE_COUNT: usize = 7;

/// One measured stage of the capture-to-present path.
///
/// These names are stable and are copied verbatim by the Swift and Kotlin
/// implementations (WS-13b) and by the UI stage table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Frame acquisition on the host.
    Capture,
    /// Host encoder submission to a finished access unit.
    Encode,
    /// Host packetisation and queue hand-off.
    Send,
    /// Viewer socket read of one complete frame.
    Recv,
    /// Viewer reassembly/reorder work before decode.
    Reassemble,
    /// Viewer decode call.
    Decode,
    /// Viewer draw/present after decode.
    Present,
}

impl Stage {
    /// Every stage, in wire order.
    pub const ALL: [Self; STAGE_COUNT] = [
        Self::Capture,
        Self::Encode,
        Self::Send,
        Self::Recv,
        Self::Reassemble,
        Self::Decode,
        Self::Present,
    ];

    /// Stable lowercase name used in telemetry and the design document.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Capture => "capture_us",
            Self::Encode => "encode_us",
            Self::Send => "send_us",
            Self::Recv => "recv_us",
            Self::Reassemble => "reassemble_us",
            Self::Decode => "decode_us",
            Self::Present => "present_us",
        }
    }

    /// Index into [`LatencySnapshot::stages`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Capture => 0,
            Self::Encode => 1,
            Self::Send => 2,
            Self::Recv => 3,
            Self::Reassemble => 4,
            Self::Decode => 5,
            Self::Present => 6,
        }
    }
}

/// Decides which frames get a traced sample.
///
/// The counter wraps; sampling stays evenly spaced across the wrap because the
/// interval is a small positive integer.
#[derive(Debug)]
pub struct Sampler {
    interval: AtomicU32,
    counter: AtomicU32,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_INTERVAL)
    }
}

impl Sampler {
    /// Creates a sampler that traces one frame in `interval` (0 is treated as 1).
    #[must_use]
    pub fn new(interval: u32) -> Self {
        Self {
            interval: AtomicU32::new(interval.max(1)),
            counter: AtomicU32::new(0),
        }
    }

    /// Current interval, always at least 1.
    #[must_use]
    pub fn interval(&self) -> u32 {
        self.interval.load(Ordering::Relaxed).max(1)
    }

    /// Changes the interval for subsequent frames.
    pub fn set_interval(&self, interval: u32) {
        self.interval.store(interval.max(1), Ordering::Relaxed);
    }

    /// Returns `true` for one frame in [`Self::interval`].
    ///
    /// This is the only work on the unsampled hot path.
    #[must_use]
    pub fn should_sample(&self) -> bool {
        let interval = self.interval();
        self.counter
            .fetch_add(1, Ordering::Relaxed)
            .is_multiple_of(interval)
    }
}

/// Fixed-size log-bucket histogram of microsecond durations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    buckets: [u32; BUCKET_COUNT],
    samples: u64,
}

impl Default for Histogram {
    fn default() -> Self {
        Self::new()
    }
}

impl Histogram {
    /// An empty histogram.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buckets: [0; BUCKET_COUNT],
            samples: 0,
        }
    }

    /// Records one duration. Saturates the bucket counter instead of growing.
    pub fn record(&mut self, micros: u32) {
        let index = bucket_index(micros);
        if let Some(bucket) = self.buckets.get_mut(index) {
            *bucket = bucket.saturating_add(1);
            self.samples = self.samples.saturating_add(1);
        }
    }

    /// Number of recorded samples.
    #[must_use]
    pub const fn samples(&self) -> u64 {
        self.samples
    }

    /// True when nothing was recorded since the last reset.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.samples == 0
    }

    /// Clears every bucket.
    pub fn reset(&mut self) {
        self.buckets = [0; BUCKET_COUNT];
        self.samples = 0;
    }

    /// Nearest-rank percentile, in microseconds.
    ///
    /// Returns the upper bound of the bucket that contains the requested rank,
    /// or 0 for an empty histogram. `percentile` is clamped to `1..=100`.
    #[must_use]
    pub fn percentile_us(&self, percentile: u8) -> u32 {
        percentile_from_counts(&self.buckets, self.samples, percentile)
    }
}

/// Percentiles for one stage over one aggregation window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StagePercentiles {
    /// Median, in microseconds.
    pub p50_us: u32,
    /// 95th percentile, in microseconds.
    pub p95_us: u32,
    /// 99th percentile, in microseconds.
    pub p99_us: u32,
    /// Samples in the window. `0` means the stage was not measured here.
    pub samples: u64,
}

/// One second of per-stage percentiles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LatencySnapshot {
    /// Indexed by [`Stage::index`].
    pub stages: [StagePercentiles; STAGE_COUNT],
    /// Length of the aggregation window in milliseconds.
    pub window_ms: u64,
}

impl LatencySnapshot {
    /// Percentiles for one stage.
    #[must_use]
    pub fn stage(&self, stage: Stage) -> StagePercentiles {
        self.stages.get(stage.index()).copied().unwrap_or_default()
    }
}

/// Lock-free version of [`Histogram`] for a frame thread that must not take a
/// mutex per frame. Recording is one atomic increment; percentiles are only
/// computed when the window is rotated (once per second).
#[derive(Debug)]
pub struct AtomicHistogram {
    buckets: [AtomicU32; BUCKET_COUNT],
    samples: AtomicU64,
}

impl Default for AtomicHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicHistogram {
    /// An empty histogram.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buckets: [const { AtomicU32::new(0) }; BUCKET_COUNT],
            samples: AtomicU64::new(0),
        }
    }

    /// Records one duration without locking.
    pub fn record(&self, micros: u32) {
        let index = bucket_index(micros);
        if let Some(bucket) = self.buckets.get(index) {
            bucket.fetch_add(1, Ordering::Relaxed);
            self.samples.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Number of recorded samples.
    #[must_use]
    pub fn samples(&self) -> u64 {
        self.samples.load(Ordering::Relaxed)
    }

    /// Takes the percentiles and clears the buckets.
    ///
    /// Only one thread may rotate a window; recording from a single frame
    /// thread may continue concurrently without losing that frame's bucket.
    pub fn take_snapshot(&self) -> StagePercentiles {
        // Fast path: skip scanning buckets when nothing was recorded.
        if self.samples.swap(0, Ordering::Relaxed) == 0 {
            return StagePercentiles::default();
        }
        let mut counts = [0u32; BUCKET_COUNT];
        let mut samples = 0u64;
        for (index, bucket) in self.buckets.iter().enumerate() {
            if let Some(slot) = counts.get_mut(index) {
                let count = bucket.swap(0, Ordering::Relaxed);
                *slot = count;
                samples = samples.saturating_add(u64::from(count));
            }
        }
        if samples == 0 {
            return StagePercentiles::default();
        }
        StagePercentiles {
            p50_us: percentile_from_counts(&counts, samples, 50),
            p95_us: percentile_from_counts(&counts, samples, 95),
            p99_us: percentile_from_counts(&counts, samples, 99),
            samples,
        }
    }
}

/// Per-stage lock-free histograms for the current one-second window.
#[derive(Debug)]
pub struct AtomicLatencyWindow {
    histograms: [AtomicHistogram; STAGE_COUNT],
}

impl Default for AtomicLatencyWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicLatencyWindow {
    /// An empty window.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            histograms: [const { AtomicHistogram::new() }; STAGE_COUNT],
        }
    }

    /// Records one duration for one stage without locking.
    pub fn record(&self, stage: Stage, micros: u32) {
        if let Some(histogram) = self.histograms.get(stage.index()) {
            histogram.record(micros);
        }
    }

    /// Takes every stage's percentiles and clears the window.
    pub fn take_snapshot(&self, window_ms: u64) -> LatencySnapshot {
        let mut stages = [StagePercentiles::default(); STAGE_COUNT];
        for (index, histogram) in self.histograms.iter().enumerate() {
            if let Some(slot) = stages.get_mut(index) {
                *slot = histogram.take_snapshot();
            }
        }
        LatencySnapshot { stages, window_ms }
    }
}

/// Per-stage histograms for the current one-second window.
#[derive(Debug, Clone)]
pub struct LatencyWindow {
    histograms: [Histogram; STAGE_COUNT],
}

impl Default for LatencyWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl LatencyWindow {
    /// An empty window.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            histograms: [const { Histogram::new() }; STAGE_COUNT],
        }
    }

    /// Records one duration for one stage.
    pub fn record(&mut self, stage: Stage, micros: u32) {
        if let Some(histogram) = self.histograms.get_mut(stage.index()) {
            histogram.record(micros);
        }
    }

    /// Number of samples recorded for one stage.
    #[must_use]
    pub fn samples(&self, stage: Stage) -> u64 {
        self.histograms
            .get(stage.index())
            .map_or(0, Histogram::samples)
    }

    /// True when no stage has a sample yet.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.histograms.iter().all(Histogram::is_empty)
    }

    /// Takes the percentiles and clears the window.
    pub fn take_snapshot(&mut self, window_ms: u64) -> LatencySnapshot {
        let mut stages = [StagePercentiles::default(); STAGE_COUNT];
        for (index, histogram) in self.histograms.iter_mut().enumerate() {
            if let Some(slot) = stages.get_mut(index) {
                *slot = StagePercentiles {
                    p50_us: histogram.percentile_us(50),
                    p95_us: histogram.percentile_us(95),
                    p99_us: histogram.percentile_us(99),
                    samples: histogram.samples(),
                };
            }
            histogram.reset();
        }
        LatencySnapshot { stages, window_ms }
    }
}

/// Maps microseconds to a log-spaced bucket.
fn bucket_index(micros: u32) -> usize {
    let value = micros.max(1);
    let log = u32::BITS - 1 - value.leading_zeros();
    if log < 3 {
        return usize::try_from(value).unwrap_or(BUCKET_COUNT - 1);
    }
    let sub = (value >> (log - 3)) & 7;
    let index = 8 + (log - 3) * 8 + sub;
    usize::try_from(index)
        .unwrap_or(BUCKET_COUNT - 1)
        .min(BUCKET_COUNT - 1)
}

/// Nearest-rank percentile over a bucket count array.
fn percentile_from_counts(counts: &[u32], samples: u64, percentile: u8) -> u32 {
    if samples == 0 {
        return 0;
    }
    let percentile = u64::from(percentile.clamp(1, 100));
    let rank = (samples * percentile).div_ceil(100).max(1);
    let mut seen = 0u64;
    for (index, count) in counts.iter().enumerate() {
        seen = seen.saturating_add(u64::from(*count));
        if seen >= rank {
            return bucket_upper_us(index);
        }
    }
    bucket_upper_us(BUCKET_COUNT - 1)
}

/// Inclusive upper bound of a bucket, in microseconds.
fn bucket_upper_us(index: usize) -> u32 {
    if index < 8 {
        return u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
    }
    let shifted = index.saturating_sub(8);
    let log = 3 + shifted / 8;
    let sub = shifted % 8;
    let shift = log.saturating_sub(3);
    let base = 9 + u64::try_from(sub).unwrap_or(0);
    let upper = (base << shift).saturating_sub(1);
    u32::try_from(upper).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampler_traces_one_in_interval_and_always_for_one() {
        let sampler = Sampler::new(3);
        let hits: Vec<bool> = (0..6).map(|_| sampler.should_sample()).collect();
        assert_eq!(hits, vec![true, false, false, true, false, false]);

        let always = Sampler::new(1);
        assert!(always.should_sample());
        assert!(always.should_sample());
    }

    #[test]
    fn sampler_treats_zero_interval_as_one_and_can_change() {
        let sampler = Sampler::new(0);
        assert_eq!(sampler.interval(), 1);
        assert!(sampler.should_sample());
        sampler.set_interval(2);
        assert_eq!(sampler.interval(), 2);
        assert!(!sampler.should_sample());
        assert!(sampler.should_sample());
    }

    #[test]
    fn histogram_percentiles_are_ordered_and_bounded() {
        let mut histogram = Histogram::new();
        for value in 1_000..=1_100 {
            histogram.record(value);
        }
        let p50 = histogram.percentile_us(50);
        let p95 = histogram.percentile_us(95);
        let p99 = histogram.percentile_us(99);
        assert!(p50 <= p95 && p95 <= p99, "{p50} {p95} {p99}");
        assert!((1_000..=1_152).contains(&p50), "p50={p50}");
        assert!((1_000..=1_280).contains(&p99), "p99={p99}");
        assert_eq!(histogram.samples(), 101);
    }

    #[test]
    fn histogram_empty_window_reports_zero() {
        let histogram = Histogram::new();
        assert_eq!(histogram.percentile_us(50), 0);
        assert!(histogram.is_empty());
    }

    #[test]
    fn histogram_survives_extreme_values_without_growing() {
        let mut histogram = Histogram::new();
        for value in [0, 1, u32::MAX, u32::MAX - 1, 5_000] {
            histogram.record(value);
        }
        assert_eq!(histogram.samples(), 5);
        assert!(histogram.percentile_us(99) > 0);
    }

    #[test]
    fn window_keeps_stages_separate_and_resets_on_snapshot() {
        let mut window = LatencyWindow::new();
        window.record(Stage::Capture, 900);
        window.record(Stage::Capture, 950);
        window.record(Stage::Encode, 4_000);

        let snapshot = window.take_snapshot(1_000);
        assert_eq!(snapshot.window_ms, 1_000);
        assert_eq!(snapshot.stage(Stage::Capture).samples, 2);
        assert_eq!(snapshot.stage(Stage::Encode).samples, 1);
        assert_eq!(snapshot.stage(Stage::Recv).samples, 0);
        assert!(snapshot.stage(Stage::Capture).p50_us < 1_024);
        assert!(snapshot.stage(Stage::Encode).p50_us >= 4_000);

        assert!(window.is_empty());
        assert_eq!(window.samples(Stage::Capture), 0);
    }

    #[test]
    fn atomic_window_records_and_clears_without_a_lock() {
        let window = AtomicLatencyWindow::new();
        for value in [900, 1_100, 5_000] {
            window.record(Stage::Capture, value);
        }
        window.record(Stage::Send, 300);

        let snapshot = window.take_snapshot(1_000);
        assert_eq!(snapshot.stage(Stage::Capture).samples, 3);
        assert_eq!(snapshot.stage(Stage::Send).samples, 1);
        assert_eq!(snapshot.stage(Stage::Encode).samples, 0);
        assert!(snapshot.stage(Stage::Capture).p95_us >= 1_100);

        let cleared = window.take_snapshot(1_000);
        assert_eq!(cleared.stage(Stage::Capture).samples, 0);
        assert_eq!(cleared.stage(Stage::Capture).p50_us, 0);
    }

    #[test]
    fn atomic_histogram_is_safe_to_record_from_many_threads() {
        let histogram = std::sync::Arc::new(AtomicHistogram::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let histogram = std::sync::Arc::clone(&histogram);
            handles.push(std::thread::spawn(move || {
                for _ in 0..250 {
                    histogram.record(2_000);
                }
            }));
        }
        for handle in handles {
            assert!(handle.join().is_ok());
        }
        assert_eq!(histogram.samples(), 1_000);
        let snapshot = histogram.take_snapshot();
        assert_eq!(snapshot.samples, 1_000);
        assert!(snapshot.p50_us >= 2_000);
    }

    #[test]
    fn stage_names_and_indexes_are_stable() {
        let names: Vec<&str> = Stage::ALL.iter().map(|stage| stage.name()).collect();
        assert_eq!(
            names,
            [
                "capture_us",
                "encode_us",
                "send_us",
                "recv_us",
                "reassemble_us",
                "decode_us",
                "present_us",
            ]
        );
        for (index, stage) in Stage::ALL.iter().enumerate() {
            assert_eq!(stage.index(), index);
        }
    }
}
