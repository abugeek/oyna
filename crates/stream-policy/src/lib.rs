//! Capability- and measurement-driven stream mode policy.
//!
//! The policy never keys on a device model. It builds a small operating-point
//! ladder from runtime capabilities and user intent, starts at a safe point,
//! and moves one rung at a time from measured decode, queue, drop, thermal,
//! and power evidence.
//!
//! The host's network ABR remains the owner of bitrate, FEC parity, and the
//! network-driven resolution cap. This policy owns the client-side choice of
//! resolution, frame rate, codec, and the bitrate ceiling requested in hello.

use std::time::Duration;

use thiserror::Error;

/// Control (TCP/TLS) port both desktop hosts listen on. The single definition
/// every crate and native shell must use instead of a `5901` literal.
pub const DEFAULT_PORT: u16 = 5901;
/// Idle heartbeat cadence of the media sender, so a viewer can tell a static
/// screen from a dead UDP path.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(1);
/// Delay before the first reconnect or wake retry.
pub const RECONNECT_FIRST_DELAY: Duration = Duration::from_millis(250);
/// Ceiling the reconnect or wake retry delay backs off to.
pub const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(4);

/// How often the caller must sample measurements. Extra calls inside this
/// interval are ignored so oscillation thresholds cannot be reached faster by
/// a chatty UI timer.
const SAMPLE_INTERVAL_MS: u64 = 1_000;
/// Minimum time between mode changes in either direction.
const MIN_DWELL_MS: u64 = 3_000;
/// No upward move for this long after a down-step. This is the primary defence
/// against oscillating between two adjacent modes.
const DOWN_COOLDOWN_MS: u64 = 30_000;
/// A mode that just failed is not retried for this long. The block is cleared
/// by an intent or capability change, or when this interval expires.
/// How long a mode that failed stays blocked from recovery.
///
/// Two minutes left a healthy link at a reduced mode long after a short bad
/// patch, which is what the owner saw as "still 540p" (rig, 2026-11-01). The
/// block still exists so a failing mode cannot be retried on every report, and
/// the climb is still one rung at a time.
const FAILED_MODE_BACKOFF_MS: u64 = 30_000;
/// Consecutive stressed samples needed before a down-step.
const STRESS_SAMPLES_TO_STEP: u8 = 2;
/// Consecutive clean samples needed before an upward move.
/// Clean samples before climbing one rung. At the one-second report cadence a
/// recovered link regains full quality in about six seconds per rung instead of
/// ten, without treating a single quiet second as evidence.
const CLEAN_SAMPLES_TO_STEP: u8 = 6;
/// Decoder queue depth that indicates the receiver cannot keep up.
const MAX_DECODE_QUEUE: u16 = 12;
/// Dropped frames in one sample interval that count as stress.
const MAX_DROPPED_PER_INTERVAL: u32 = 3;
/// Late frames in one sample interval that count as stress.
const MAX_LATE_PER_INTERVAL: u32 = 5;
/// Loss or NACK pressure that blocks upward moves. The host ABR owns the
/// response; the client only avoids climbing while the path is stressed.
const NETWORK_STRESS_PPM: u32 = 50_000;
/// An arrival gap this large means frames are reaching the client late.
///
/// A healthy 30 fps link shows a p95 gap of about one frame interval, because
/// a frame leaves the host as a burst. A 2.4 GHz path with a congested channel
/// stalls for 250-500 ms now and then (measured on the rig with plain ping:
/// p99 = 333 ms), which costs a few presented frames per second. That is a
/// latency problem: a smaller picture is not delivered any sooner, so the
/// client must not trade resolution for it. The host ABR owns the network
/// response.
const NETWORK_LATE_GAP_MS: u32 = 120;
/// How long after a session start or a mode change measurements are ignored.
///
/// A new session begins with an empty jitter buffer, a cold decoder, and a
/// keyframe that costs several frame intervals to decode, so `presented_fps`
/// is far below the target for the first samples. Two stressed samples are
/// enough to step down, so the policy used to drop 1080p to 540p about 1.7 s
/// into every session before the stream had a chance to settle (rig,
/// 2026-11-08). Three seconds covers the warm-up and still reacts to a mode
/// that is genuinely too heavy.
const SETTLE_MS: u64 = 3_000;

/// A video codec the client can request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    /// H.264/AVC.
    H264,
    /// H.265/HEVC.
    Hevc,
}

/// One decoder's runtime limits for a codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodecCapability {
    /// Whether the decoder is hardware accelerated.
    pub hardware: bool,
    /// Maximum supported coded width in pixels.
    pub max_width: u16,
    /// Maximum supported coded height in pixels.
    pub max_height: u16,
    /// Maximum supported frame rate, measured at `max_width` x `max_height`.
    ///
    /// This is not a global ceiling: a decoder that reports 1080p30 here can
    /// still decode 720p60, because the real limit is macroblocks per second.
    /// See [`CodecCapability::supports`].
    pub max_fps: u16,
}

impl CodecCapability {
    /// Whether this decoder can decode `width` x `height` at `fps`.
    ///
    /// Decoders are limited by macroblocks per second, not by one frame rate:
    /// a 1080p30 decoder usually does 720p60. `max_fps` is measured at
    /// `max_width` x `max_height`, so those three numbers define the block
    /// budget, and a smaller picture may run faster.
    ///
    /// Comparing `fps` against `max_fps` directly threw away every 60 fps mode
    /// on a device whose decoder caps at 1080p30, so the ladder held only 30 fps
    /// modes and the client could not stream at 60 fps at any resolution
    /// (measured on a Snapdragon 662, 2026-11-08).
    const fn supports(self, width: u16, height: u16, fps: u16) -> bool {
        if !self.hardware || self.max_width < width || self.max_height < height {
            return false;
        }
        let budget = macroblocks(self.max_width, self.max_height) * self.max_fps as u32;
        macroblocks(width, height) * fps as u32 <= budget
    }
}

/// Macroblocks in one frame, the unit MediaCodec budgets decoders in.
const fn macroblocks(width: u16, height: u16) -> u32 {
    let columns = (width as u32).div_ceil(16);
    let rows = (height as u32).div_ceil(16);
    columns * rows
}

/// Runtime capabilities supplied by a platform adapter.
///
/// This is deliberately a range and feature model, not an identity. A device
/// model never appears here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// Active display refresh rate. Values outside 30-120 are clamped when the
    /// ladder is built.
    pub display_hz: u16,
    /// H.264 decoder limits, when available.
    pub h264: Option<CodecCapability>,
    /// HEVC decoder limits, when available.
    pub hevc: Option<CodecCapability>,
}

/// What the user is optimizing for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Intent {
    /// Minimize bandwidth and battery use.
    Saver,
    /// Sharp desktop text with stable motion. The default.
    #[default]
    Balanced,
    /// Maximum detail on a strong link.
    Quality,
    /// Minimum input-to-photon delay; keeps frame rate over resolution.
    Latency,
}

/// One concrete operating point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mode {
    /// Coded width in pixels.
    pub width: u16,
    /// Coded height in pixels.
    pub height: u16,
    /// Coded frame rate.
    pub fps: u16,
    /// Codec requested in hello.
    pub codec: Codec,
    /// Constant-quality target passed in hello.
    pub cq: u8,
    /// Bitrate ceiling passed in hello, in bits per second. The host's ABR
    /// may lower the actual target below this value.
    pub bitrate_cap_bps: u32,
}

/// Thermal pressure reported by the platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Thermal {
    /// No pressure.
    #[default]
    Nominal,
    /// Warm but not throttled.
    Fair,
    /// The platform is throttling.
    Serious,
    /// Imminent shutdown or severe throttling.
    Critical,
}

/// Measurements for one sample interval.
///
/// Counters are deltas since the previous call. The caller owns the interval;
/// this crate only evaluates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Measurements {
    /// Decode time p50 in milliseconds.
    pub decode_p50_ms: u32,
    /// Decode time p95 in milliseconds. This drives decode pressure.
    pub decode_p95_ms: u32,
    /// Frames that arrived in the interval.
    pub arrived_fps: u16,
    /// Frames presented in the interval.
    pub presented_fps: u16,
    /// Decoder input frames dropped in the interval.
    pub dropped_frames: u32,
    /// Frames released after their target presentation time.
    pub late_frames: u32,
    /// Frames currently queued for the decoder.
    pub decode_queue: u16,
    /// Control-channel round-trip time in milliseconds.
    pub rtt_ms: u32,
    /// Pre-repair media loss in parts per million.
    pub loss_ppm: u32,
    /// NACK requests in parts per million.
    pub nack_ppm: u32,
    /// p95 media-packet arrival gap in milliseconds.
    pub arrival_gap_p95_ms: u32,
    /// Current thermal state.
    pub thermal: Thermal,
    /// Whether the platform is in low-power mode.
    pub low_power: bool,
}

/// Why the policy returned the current mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No change was warranted.
    Hold,
    /// Decode time, queue depth, or frame drops forced a down-step.
    DecodePressure,
    /// Thermal pressure forced a down-step.
    Thermal,
    /// Low-power mode forced a down-step.
    LowPower,
    /// Network pressure blocked an upward move; the host ABR owns the response.
    NetworkStress,
    /// Clean samples allowed an upward move.
    Recover,
    /// The user changed intent and the ladder was rebuilt.
    IntentChanged,
    /// Platform capabilities changed and the ladder was rebuilt.
    CapabilitiesChanged,
}

/// The policy's answer for one update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    /// The mode to apply.
    pub mode: Mode,
    /// Whether this decision differs from the previous mode.
    pub changed: bool,
    /// Why the decision was made.
    pub reason: Reason,
}

/// Failure modes when constructing or rebuilding a policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PolicyError {
    /// Neither codec supports any mode allowed by the intent.
    #[error("no supported hardware decoder mode for this intent")]
    NoSupportedMode,
}

mod ladder;
mod policy;
#[cfg(test)]
mod tests;

pub use policy::Policy;
