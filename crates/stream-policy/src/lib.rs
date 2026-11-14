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
/// UDP port of the LAN spectator multicast group.
pub const MULTICAST_PORT: u16 = 5991;
/// IPv4 administratively scoped multicast group for LAN spectator streaming.
/// There was never a second address in use: `239.255.77.88` is the only value
/// the code and the threat model have ever carried.
pub const MULTICAST_GROUP_V4: [u8; 4] = [239, 255, 77, 88];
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

#[derive(Debug, Clone, Copy)]
struct Profile {
    cq: u8,
    bitrate_cap_bps: u32,
}

const fn profile(intent: Intent) -> Profile {
    match intent {
        Intent::Saver => Profile {
            cq: 72,
            bitrate_cap_bps: 4_000_000,
        },
        Intent::Balanced => Profile {
            cq: 84,
            bitrate_cap_bps: 8_000_000,
        },
        Intent::Quality => Profile {
            cq: 84,
            bitrate_cap_bps: 20_000_000,
        },
        Intent::Latency => Profile {
            cq: 72,
            bitrate_cap_bps: 8_000_000,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Resolution {
    width: u16,
    height: u16,
}

const R_1440: Resolution = Resolution {
    width: 2560,
    height: 1440,
};
const R_1080: Resolution = Resolution {
    width: 1920,
    height: 1080,
};
const R_720: Resolution = Resolution {
    width: 1280,
    height: 720,
};
const R_540: Resolution = Resolution {
    width: 960,
    height: 540,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModeSpec {
    width: u16,
    height: u16,
    fps: u16,
}

fn push_spec(specs: &mut Vec<ModeSpec>, resolution: Resolution, fps: u16, display_hz: u16) {
    let fps = fps.min(display_hz);
    if fps < 30 {
        return;
    }
    if specs.iter().any(|spec| {
        spec.width == resolution.width && spec.height == resolution.height && spec.fps == fps
    }) {
        return;
    }
    specs.push(ModeSpec {
        width: resolution.width,
        height: resolution.height,
        fps,
    });
}

/// Builds the intent ladder. Order is best to worst; a down-step moves toward
/// the end, an upward move toward the front. The order encodes the intent's
/// trade-off between sharpness, motion, and bandwidth.
fn mode_specs(intent: Intent, display_hz: u16, host_max_fps: Option<u16>) -> Vec<ModeSpec> {
    // The screen's refresh is the ceiling only when the host can produce it.
    // A 120 Hz viewer on a host whose output runs at 60 would otherwise ask for
    // frames that never arrive, and every one of them would be a late frame.
    let display_hz = effective_hz(display_hz, host_max_fps);
    let resolutions: &[Resolution] = match intent {
        Intent::Quality => &[R_1440, R_1080, R_720],
        Intent::Balanced | Intent::Latency => &[R_1080, R_720, R_540],
        Intent::Saver => &[R_720, R_540],
    };
    let mut frame_rates = vec![60, 30];
    if intent == Intent::Latency && display_hz > 60 {
        frame_rates.push(display_hz);
    }
    let mut specs = Vec::new();
    for resolution in resolutions {
        for &fps in &frame_rates {
            // Latency keeps the 60/display-rate modes before dropping to
            // 30 fps; 1080p30 is not a useful latency fallback.
            if intent == Intent::Latency && *resolution == R_1080 && fps == 30 {
                continue;
            }
            push_spec(&mut specs, *resolution, fps, display_hz);
        }
    }
    // Down-steps must always reduce decode cost. Without this, a resolution
    // step could silently double the frame rate (for example 1080p30 ->
    // 720p60) and make a decoder backlog worse. Cost is pixels times frames;
    // the intent only breaks equal-cost ties (resolution for desktop intents,
    // frame rate for Latency).
    specs.sort_by(|left, right| {
        let left_cost = u64::from(left.width) * u64::from(left.height) * u64::from(left.fps);
        let right_cost = u64::from(right.width) * u64::from(right.height) * u64::from(right.fps);
        let by_cost = right_cost.cmp(&left_cost);
        if by_cost != std::cmp::Ordering::Equal {
            return by_cost;
        }
        if intent == Intent::Latency {
            right
                .fps
                .cmp(&left.fps)
                .then_with(|| right.width.cmp(&left.width))
        } else {
            right
                .width
                .cmp(&left.width)
                .then_with(|| right.fps.cmp(&left.fps))
        }
    });
    specs
}

/// The frame rate both ends can actually do: the screen's refresh, capped by
/// what the host said it can produce.
fn effective_hz(display_hz: u16, host_max_fps: Option<u16>) -> u16 {
    let display_hz = display_hz.clamp(30, 120);
    match host_max_fps {
        Some(host) if host > 0 => display_hz.min(host.clamp(30, 120)),
        _ => display_hz,
    }
}

fn supported_codec(
    capabilities: &Capabilities,
    width: u16,
    height: u16,
    fps: u16,
) -> Option<Codec> {
    if capabilities
        .hevc
        .is_some_and(|capability| capability.supports(width, height, fps))
    {
        Some(Codec::Hevc)
    } else if capabilities
        .h264
        .is_some_and(|capability| capability.supports(width, height, fps))
    {
        Some(Codec::H264)
    } else {
        None
    }
}

fn bitrate_cap_for(profile_cap_bps: u32, width: u16, height: u16) -> u32 {
    // A 1440p desktop needs more bits than 1080p for the same CQ target. The
    // host's ABR can still lower the target below this ceiling on a weak path.
    if width >= R_1440.width && height >= R_1440.height {
        profile_cap_bps.saturating_mul(3) / 2
    } else {
        profile_cap_bps
    }
}

fn build_ladder(
    capabilities: &Capabilities,
    intent: Intent,
    host_max_fps: Option<u16>,
) -> Vec<Mode> {
    let profile = profile(intent);
    let mut ladder = Vec::new();
    for spec in mode_specs(intent, capabilities.display_hz, host_max_fps) {
        if let Some(codec) = supported_codec(capabilities, spec.width, spec.height, spec.fps) {
            ladder.push(Mode {
                width: spec.width,
                height: spec.height,
                fps: spec.fps,
                codec,
                cq: profile.cq,
                bitrate_cap_bps: bitrate_cap_for(profile.bitrate_cap_bps, spec.width, spec.height),
            });
        }
    }
    ladder
}

fn safe_start(
    ladder: &[Mode],
    intent: Intent,
    display_hz: u16,
    host_max_fps: Option<u16>,
) -> usize {
    let (max_width, target_fps) = match intent {
        Intent::Saver => (R_720.width, 60),
        // Quality starts at 1440p30 so a capable device gets the sharper
        // desktop immediately; clean samples then climb to 1440p60. Balanced
        // and Latency keep the safer 1080p60 start.
        Intent::Quality => (R_1440.width, 30),
        Intent::Balanced | Intent::Latency => (R_1080.width, 60),
    };
    let target_fps = target_fps.min(effective_hz(display_hz, host_max_fps));
    // Balanced is a desktop intent, so it starts at the sharpest mode within
    // its resolution cap even when that mode cannot reach the target frame
    // rate: 1080p30 reads better than 720p60 for text. Latency is a game
    // intent and takes the frame rate instead, which is why it skips 1080p30
    // when the ladder is built.
    if intent == Intent::Balanced {
        return ladder
            .iter()
            .position(|mode| mode.width <= max_width)
            .unwrap_or(0);
    }
    ladder
        .iter()
        .position(|mode| mode.width <= max_width && mode.fps == target_fps)
        .or_else(|| {
            ladder
                .iter()
                .position(|mode| mode.width <= max_width && mode.fps <= target_fps)
        })
        .unwrap_or(0)
}

/// Stateful policy for one client session.
#[derive(Debug)]
pub struct Policy {
    capabilities: Capabilities,
    intent: Intent,
    ladder: Vec<Mode>,
    index: usize,
    current: Mode,
    last_change_ms: u64,
    last_update_ms: u64,
    stress_samples: u8,
    clean_samples: u8,
    cooldown_until_ms: u64,
    /// Better modes at indices below this value failed recently and must not
    /// be retried until `blocked_until_ms`.
    blocked_above_index: usize,
    blocked_until_ms: u64,
    /// The host's own frame-rate ceiling (Phase 3 plan 08 M1), from its
    /// `maxFps` capability. `None` means the host did not say, which is what an
    /// older host does and is treated as no limit.
    host_max_fps: Option<u16>,
    /// Measurements are not judged before this time. A session starts with an
    /// empty jitter buffer, a cold decoder, and a keyframe that takes longer to
    /// decode than the frames after it, so the first samples always look
    /// stressed. See [`SETTLE_MS`].
    settle_until_ms: u64,
    /// Whether the settle window has been anchored to the first sample.
    settled: bool,
}

impl Policy {
    /// Creates a policy at the safe start for `intent`.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::NoSupportedMode`] when neither codec can decode
    /// any mode allowed by the intent.
    pub fn new(capabilities: Capabilities, intent: Intent) -> Result<Self, PolicyError> {
        let ladder = build_ladder(&capabilities, intent, None);
        let index = safe_start(&ladder, intent, capabilities.display_hz, None);
        let Some(current) = ladder.get(index).copied() else {
            return Err(PolicyError::NoSupportedMode);
        };
        Ok(Self {
            capabilities,
            intent,
            ladder,
            index,
            current,
            last_change_ms: 0,
            last_update_ms: 0,
            stress_samples: 0,
            clean_samples: 0,
            cooldown_until_ms: 0,
            blocked_above_index: 0,
            blocked_until_ms: 0,
            host_max_fps: None,
            settle_until_ms: 0,
            settled: false,
        })
    }

    /// Resumes a policy at a specific mode, usually after a resolution-changing
    /// reconnect. Modes better than `mode` stay blocked for the failed-mode
    /// backoff, so the new session cannot immediately climb back and oscillate.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::NoSupportedMode`] when `mode` is not on the
    /// ladder for these capabilities and intent.
    pub fn resume_at(
        capabilities: Capabilities,
        intent: Intent,
        mode: Mode,
        now_ms: u64,
    ) -> Result<Self, PolicyError> {
        let mut policy = Self::new(capabilities, intent)?;
        let Some(index) = policy
            .ladder
            .iter()
            .position(|candidate| *candidate == mode)
        else {
            return Err(PolicyError::NoSupportedMode);
        };
        policy.index = index;
        policy.current = mode;
        policy.last_change_ms = now_ms;
        policy.last_update_ms = now_ms;
        policy.blocked_above_index = index;
        policy.blocked_until_ms = now_ms.saturating_add(FAILED_MODE_BACKOFF_MS);
        policy.settle_until_ms = now_ms.saturating_add(SETTLE_MS);
        policy.settled = true;
        Ok(policy)
    }

    /// The mode to apply now.
    #[must_use]
    pub const fn mode(&self) -> Mode {
        self.current
    }

    /// The current intent.
    #[must_use]
    pub const fn intent(&self) -> Intent {
        self.intent
    }

    /// Changes intent, rebuilds the ladder, and returns to that intent's safe
    /// start.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::NoSupportedMode`] when the new intent has no
    /// supported mode.
    pub fn set_intent(&mut self, intent: Intent) -> Result<Decision, PolicyError> {
        if intent == self.intent {
            return Ok(self.decision(false, Reason::Hold));
        }
        let previous = self.current;
        self.intent = intent;
        self.rebuild()?;
        Ok(Decision {
            mode: self.current,
            changed: self.current != previous,
            reason: Reason::IntentChanged,
        })
    }

    /// Updates capabilities, rebuilds the ladder, and returns to the safe start
    /// for the current intent. Use this for codec fallback after a decoder
    /// rejection.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::NoSupportedMode`] when the new capabilities have
    /// no supported mode.
    pub fn set_capabilities(
        &mut self,
        capabilities: Capabilities,
    ) -> Result<Decision, PolicyError> {
        let previous = self.current;
        self.capabilities = capabilities;
        self.rebuild()?;
        Ok(Decision {
            mode: self.current,
            changed: self.current != previous,
            reason: Reason::CapabilitiesChanged,
        })
    }

    /// Sets the host's frame-rate ceiling and rebuilds the ladder.
    ///
    /// `None` means the host did not advertise `maxFps`, which is what an older
    /// host does; it is treated as no limit rather than as zero.
    ///
    /// # Errors
    ///
    /// Returns [`PolicyError::NoSupportedMode`] when the ceiling leaves no
    /// supported mode, which can only happen if the host reports a rate below
    /// the lowest rung.
    pub fn set_host_max_fps(&mut self, max_fps: Option<u16>) -> Result<Decision, PolicyError> {
        let max_fps = max_fps.filter(|fps| *fps > 0);
        if max_fps == self.host_max_fps {
            return Ok(self.decision(false, Reason::Hold));
        }
        let previous = self.current;
        self.host_max_fps = max_fps;
        self.rebuild()?;
        Ok(Decision {
            mode: self.current,
            changed: self.current != previous,
            reason: Reason::CapabilitiesChanged,
        })
    }

    /// The host's frame-rate ceiling, when it advertised one.
    #[must_use]
    pub const fn host_max_fps(&self) -> Option<u16> {
        self.host_max_fps
    }

    /// Whether the host's own output is what limits the frame rate.
    ///
    /// This is what the session says "Limited to 60 fps by the PC's display"
    /// from: the screen could do more, and the host cannot. Plan 11's virtual
    /// display is the fix; until then the person should know why.
    #[must_use]
    pub fn host_display_limited(&self) -> bool {
        self.host_max_fps
            .is_some_and(|host| host < self.capabilities.display_hz)
    }

    /// Evaluates one sample interval.
    ///
    /// `now_ms` is a monotonic millisecond clock. Calls less than one second
    /// apart are ignored.
    pub fn update(&mut self, measurements: &Measurements, now_ms: u64) -> Decision {
        if now_ms.saturating_sub(self.last_update_ms) < SAMPLE_INTERVAL_MS {
            return self.decision(false, Reason::Hold);
        }
        self.last_update_ms = now_ms;
        if !self.settled {
            self.settled = true;
            self.settle_until_ms = now_ms.saturating_add(SETTLE_MS);
        }
        if now_ms < self.settle_until_ms {
            // Warm-up: the decoder is cold and the jitter buffer is empty, so
            // cadence and drop counters say nothing about the mode yet.
            return self.decision(false, Reason::Hold);
        }

        let low_power = measurements.low_power;
        let thermal = matches!(measurements.thermal, Thermal::Serious | Thermal::Critical);
        if thermal || low_power {
            return self.handle_thermal(now_ms, low_power);
        }

        let budget_ms = 1_000 / u32::from(self.current.fps.max(1));
        // p50 is the sustained signal; p95 alone is often scheduler jitter.
        // A stream with a 10 ms median and a 21 ms p95 can still present every
        // frame. Step down only when the median is also above 80% of the
        // budget, or when the decoder queue/drop counters prove a backlog.
        let p50_slow = measurements.decode_p50_ms > budget_ms * 8 / 10;
        let p95_slow = measurements.decode_p95_ms > budget_ms;
        // A high p95 with a healthy median is usually jitter. If the client is
        // also presenting far fewer frames than requested, the tail is real
        // and the mode is not sustainable.
        //
        // A late arrival is not decode pressure: the frame was not there to
        // decode. Stepping resolution down for it made a latency-bound 2.4 GHz
        // link walk 1080p30 to 540p30 while the decoder reported no queue and
        // no drops (rig, 2026-11-08).
        let network_late = measurements.arrival_gap_p95_ms >= NETWORK_LATE_GAP_MS;
        // On a desktop host that skips unchanged frames, `arrived_fps` during
        // mouse movement or intermittent window drags is legitimately below
        // `self.current.fps`. Compare presentation against what actually
        // arrived when the caller reports `arrived_fps`, and ignore tiny
        // sub-5-fps bursts where a single frame in flight skews the ratio.
        let expected_fps = if measurements.arrived_fps > 0 {
            self.current.fps.min(measurements.arrived_fps)
        } else {
            self.current.fps
        };
        let enough_arrivals = measurements.arrived_fps == 0 || measurements.arrived_fps >= 5;
        let presentation_lagging = enough_arrivals
            && measurements.presented_fps > 0
            && u32::from(measurements.presented_fps) * 100 < u32::from(expected_fps) * 90
            && !network_late;
        // Asynchronous platform decoders (MediaCodec) pipeline frames: a
        // 20 ms feed-to-output latency can still sustain 60 fps. Such adapters
        // leave both decode percentiles at zero and let presentation cadence,
        // drops, and queue depth drive pressure.
        let decode_stressed = if measurements.decode_p95_ms == 0 {
            presentation_lagging
        } else {
            (presentation_lagging || p50_slow) && p95_slow
        };
        let queue_stressed = measurements.decode_queue > MAX_DECODE_QUEUE;
        let drops_stressed = measurements.dropped_frames > MAX_DROPPED_PER_INTERVAL
            || measurements.late_frames > MAX_LATE_PER_INTERVAL;

        if decode_stressed || queue_stressed || drops_stressed {
            self.stress_samples = self.stress_samples.saturating_add(1);
            self.clean_samples = 0;
            if self.stress_samples >= STRESS_SAMPLES_TO_STEP && self.can_change(now_ms) {
                self.stress_samples = 0;
                if let Some(index) = self.next_index() {
                    return self.apply(index, now_ms, Reason::DecodePressure, true);
                }
            }
            return self.decision(false, Reason::DecodePressure);
        }

        self.stress_samples = 0;
        let network_stressed = measurements.loss_ppm > NETWORK_STRESS_PPM
            || measurements.nack_ppm > NETWORK_STRESS_PPM;
        if network_stressed {
            self.clean_samples = 0;
            return self.decision(false, Reason::NetworkStress);
        }

        self.clean_samples = self.clean_samples.saturating_add(1);
        if self.clean_samples >= CLEAN_SAMPLES_TO_STEP
            && self.can_change(now_ms)
            && now_ms >= self.cooldown_until_ms
        {
            self.clean_samples = 0;
            if let Some(index) = self.previous_index(now_ms) {
                return self.apply(index, now_ms, Reason::Recover, false);
            }
        }
        self.decision(false, Reason::Hold)
    }

    fn handle_thermal(&mut self, now_ms: u64, low_power: bool) -> Decision {
        self.stress_samples = self.stress_samples.saturating_add(1);
        self.clean_samples = 0;
        let reason = if low_power {
            Reason::LowPower
        } else {
            Reason::Thermal
        };
        if !self.can_change(now_ms) {
            return self.decision(false, reason);
        }
        if let Some(index) = self.thermal_index() {
            self.stress_samples = 0;
            return self.apply(index, now_ms, reason, true);
        }
        self.decision(false, reason)
    }

    fn rebuild(&mut self) -> Result<(), PolicyError> {
        let ladder = build_ladder(&self.capabilities, self.intent, self.host_max_fps);
        if ladder.is_empty() {
            return Err(PolicyError::NoSupportedMode);
        }
        let index = safe_start(
            &ladder,
            self.intent,
            self.capabilities.display_hz,
            self.host_max_fps,
        );
        self.current = ladder[index];
        self.ladder = ladder;
        self.index = index;
        self.last_change_ms = 0;
        self.last_update_ms = 0;
        self.stress_samples = 0;
        self.clean_samples = 0;
        self.cooldown_until_ms = 0;
        self.blocked_above_index = 0;
        self.blocked_until_ms = 0;
        Ok(())
    }

    fn can_change(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.last_change_ms) >= MIN_DWELL_MS
    }

    fn next_index(&self) -> Option<usize> {
        let next = self.index.saturating_add(1);
        (next < self.ladder.len()).then_some(next)
    }

    /// The next better mode that does not lower resolution and is not inside
    /// the failed-mode block. Skipping lower-resolution modes on recovery
    /// keeps a brief drop to 720p from turning into a permanent resolution
    /// downgrade just to gain frame rate.
    fn previous_index(&self, now_ms: u64) -> Option<usize> {
        let floor = if now_ms < self.blocked_until_ms {
            self.blocked_above_index
        } else {
            0
        };
        let mut index = self.index.checked_sub(1)?;
        loop {
            if index < floor {
                return None;
            }
            if self.ladder[index].width >= self.current.width
                && self.ladder[index].height >= self.current.height
            {
                return Some(index);
            }
            index = index.checked_sub(1)?;
        }
    }

    /// For thermal and low-power pressure, reduce frame rate to 30 before
    /// dropping resolution. If already at 30 fps, take the next lower rung.
    fn thermal_index(&self) -> Option<usize> {
        if self.current.fps > 30 {
            let start = self.index.saturating_add(1);
            return (start..self.ladder.len()).find(|&index| self.ladder[index].fps <= 30);
        }
        self.next_index()
    }

    fn apply(&mut self, index: usize, now_ms: u64, reason: Reason, down: bool) -> Decision {
        let Some(mode) = self.ladder.get(index).copied() else {
            return self.decision(false, Reason::Hold);
        };
        self.index = index;
        self.current = mode;
        self.last_change_ms = now_ms;
        self.stress_samples = 0;
        self.clean_samples = 0;
        self.settle_until_ms = now_ms.saturating_add(SETTLE_MS);
        if down {
            self.cooldown_until_ms = now_ms.saturating_add(DOWN_COOLDOWN_MS);
            self.blocked_above_index = index;
            self.blocked_until_ms = now_ms.saturating_add(FAILED_MODE_BACKOFF_MS);
        }
        Decision {
            mode,
            changed: true,
            reason,
        }
    }

    const fn decision(&self, changed: bool, reason: Reason) -> Decision {
        Decision {
            mode: self.current,
            changed,
            reason,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{
        Capabilities, Codec, CodecCapability, Decision, Intent, Measurements, Mode, Policy,
        PolicyError, Reason, Thermal,
    };

    fn caps(display_hz: u16) -> Capabilities {
        Capabilities {
            display_hz,
            h264: Some(CodecCapability {
                hardware: true,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
            }),
            hevc: Some(CodecCapability {
                hardware: true,
                max_width: 2560,
                max_height: 1440,
                max_fps: 60,
            }),
        }
    }

    /// A device whose decoders keep up with `decoder_fps`, on a screen at
    /// `display_hz`. The plain `caps` helper caps both decoders at 60, which is
    /// what a 120 Hz test must not inherit.
    fn caps_hz(display_hz: u16, decoder_fps: u16) -> Capabilities {
        Capabilities {
            display_hz,
            h264: Some(CodecCapability {
                hardware: true,
                max_width: 1920,
                max_height: 1080,
                max_fps: decoder_fps,
            }),
            hevc: Some(CodecCapability {
                hardware: true,
                max_width: 2560,
                max_height: 1440,
                max_fps: decoder_fps,
            }),
        }
    }

    fn good() -> Measurements {
        Measurements {
            decode_p95_ms: 5,
            ..Measurements::default()
        }
    }

    fn stressed() -> Measurements {
        Measurements {
            decode_p50_ms: 30,
            decode_p95_ms: 30,
            ..Measurements::default()
        }
    }

    fn feed_good(policy: &mut Policy, mut now: u64, samples: u32) -> (u64, Decision) {
        let mut last = policy.update(&good(), now);
        for _ in 1..samples {
            now += 1_000;
            last = policy.update(&good(), now);
        }
        (now, last)
    }

    /// A policy whose warm-up window has already elapsed.
    ///
    /// Steady-state tests are about how the policy reacts to measurements, not
    /// about the warm-up, so they start past [`super::SETTLE_MS`] instead of
    /// spending their first samples inside it.
    fn settled(capabilities: Capabilities, intent: Intent) -> Policy {
        let mut policy = Policy::new(capabilities, intent).unwrap();
        policy.settled = true;
        policy.settle_until_ms = 0;
        policy
    }

    #[test]
    fn a_1080p30_decoder_still_gets_sixty_fps_at_720p() {
        // The shape a Snapdragon 662 reports: the vendor caps the hardware
        // decoder at 244800 macroblocks per second, which is exactly 1080p30
        // and comfortably 720p60. Comparing frame rate against `max_fps`
        // globally threw every 60 fps mode away, so the client could not stream
        // at 60 fps at any resolution.
        let capability = CodecCapability {
            hardware: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: 30,
        };
        assert!(capability.supports(1920, 1080, 30));
        assert!(
            !capability.supports(1920, 1080, 60),
            "1080p60 is over budget"
        );
        assert!(capability.supports(1280, 720, 60), "720p60 fits the budget");
        assert!(capability.supports(960, 540, 60));
        assert!(!capability.supports(2560, 1440, 30), "1440p is too large");
        assert!(
            !capability.supports(1280, 720, 120),
            "720p120 is over budget"
        );
    }

    #[test]
    fn a_1080p60_decoder_keeps_1080p60() {
        let capability = CodecCapability {
            hardware: true,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        };
        assert!(capability.supports(1920, 1080, 60));
        assert!(capability.supports(1280, 720, 60));
    }

    #[test]
    fn a_software_decoder_is_never_offered() {
        let capability = CodecCapability {
            hardware: false,
            max_width: 1920,
            max_height: 1080,
            max_fps: 60,
        };
        assert!(!capability.supports(1280, 720, 30));
    }

    #[test]
    fn balanced_starts_at_1080p60_with_the_intent_cap() {
        let policy = settled(caps(60), Intent::Balanced);
        let mode = policy.mode();
        assert_eq!((mode.width, mode.height, mode.fps), (1920, 1080, 60));
        assert_eq!(mode.codec, Codec::Hevc);
        assert_eq!(mode.cq, 84);
        assert_eq!(mode.bitrate_cap_bps, 8_000_000);
    }

    #[test]
    fn quality_climbs_to_1440p60_after_clean_samples() {
        let mut policy = settled(caps(60), Intent::Quality);
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().height, 1440);
        assert_eq!(policy.mode().fps, 30);
        assert_eq!(policy.mode().bitrate_cap_bps, 30_000_000);
        // Six clean samples is one rung; the tenth is not a second climb.
        let (_, decision) = feed_good(&mut policy, 1_000, 6);
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::Recover);
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().fps, 60);
        let (_, later) = feed_good(&mut policy, 7_000, 4);
        assert!(
            !later.changed,
            "a second rung needs another six clean samples"
        );
    }

    #[test]
    fn ladder_cost_is_monotonic_for_every_intent() {
        for intent in [
            Intent::Saver,
            Intent::Balanced,
            Intent::Quality,
            Intent::Latency,
        ] {
            let ladder = super::build_ladder(&caps(60), intent, None);
            let costs: Vec<u64> = ladder
                .iter()
                .map(|mode| u64::from(mode.width) * u64::from(mode.height) * u64::from(mode.fps))
                .collect();
            assert!(
                costs.windows(2).all(|pair| pair[0] >= pair[1]),
                "{intent:?} ladder is not cost-monotonic: {costs:?}"
            );
        }
    }

    #[test]
    fn asynchronous_decoder_uses_presentation_lag_not_latency() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let lagging = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            presented_fps: 40,
            ..good()
        };
        assert!(!policy.update(&lagging, 1_000).changed);
        assert!(!policy.update(&lagging, 2_000).changed);
        let decision = policy.update(&lagging, 3_000);
        assert!(decision.changed);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn sparse_desktop_arrivals_do_not_trigger_decode_pressure() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let sparse = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            arrived_fps: 12,
            presented_fps: 12,
            ..good()
        };
        for now in [1_000, 2_000, 3_000, 4_000] {
            let decision = policy.update(&sparse, now);
            assert!(!decision.changed, "sparse arrivals at {now} ms stepped down");
        }
        let burst = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            arrived_fps: 2,
            presented_fps: 1,
            ..good()
        };
        for now in [5_000, 6_000, 7_000] {
            let decision = policy.update(&burst, now);
            assert!(!decision.changed, "2-fps burst at {now} ms stepped down");
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn a_cold_session_does_not_step_down_before_it_settles() {
        let mut policy = Policy::new(caps(60), Intent::Balanced).unwrap();
        assert_eq!(policy.mode().width, 1920);
        // A session starts with an empty jitter buffer and a cold decoder, so
        // the first samples always present far below the target. That is not
        // evidence about the mode.
        let warming = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            presented_fps: 4,
            dropped_frames: 9,
            ..good()
        };
        for now in [1_000, 2_000, 3_000] {
            let decision = policy.update(&warming, now);
            assert!(!decision.changed, "warm-up sample at {now} ms stepped down");
            assert_eq!(decision.reason, Reason::Hold);
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
        // Once the window has elapsed the same measurements do count.
        assert!(!policy.update(&warming, 4_000).changed);
        let decision = policy.update(&warming, 5_000);
        assert!(decision.changed);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn a_mode_change_restarts_the_settle_window() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let lagging = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            presented_fps: 40,
            ..good()
        };
        assert!(!policy.update(&lagging, 1_000).changed);
        assert!(!policy.update(&lagging, 2_000).changed);
        // The dwell rule holds the change until 3 s after the last one.
        let decision = policy.update(&lagging, 3_000);
        assert!(decision.changed, "two stressed samples step down");
        let changed_at = 3_000;
        // The new mode gets its own warm-up: the decoder has to reconfigure and
        // the buffer has to refill, so the next samples must not step again.
        for now in [4_000, 5_000, 6_000] {
            let decision = policy.update(&lagging, now);
            assert!(
                !decision.changed,
                "sample at {now} ms stepped down inside the settle window opened at {changed_at} ms"
            );
        }
    }

    #[test]
    fn a_late_arrival_does_not_cost_resolution() {
        let mut policy = settled(caps(60), Intent::Balanced);
        // The decoder is idle: no queue, no drops. Frames are simply arriving
        // late, which is what a congested 2.4 GHz channel does.
        let late = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            presented_fps: 26,
            arrival_gap_p95_ms: 300,
            ..good()
        };
        for now in [1_000, 2_000, 3_000, 4_000, 5_000, 6_000] {
            let decision = policy.update(&late, now);
            assert!(
                !decision.changed,
                "a late arrival at {now} ms stepped the mode down"
            );
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn a_decoder_backlog_still_steps_down_when_arrivals_are_late() {
        let mut policy = settled(caps(60), Intent::Balanced);
        // Late arrivals must not mask a decoder that genuinely cannot keep up:
        // the queue is the direct evidence, and it still counts.
        let backlogged = Measurements {
            decode_p50_ms: 0,
            decode_p95_ms: 0,
            presented_fps: 26,
            decode_queue: 20,
            arrival_gap_p95_ms: 300,
            ..good()
        };
        assert!(!policy.update(&backlogged, 1_000).changed);
        assert!(!policy.update(&backlogged, 2_000).changed);
        let decision = policy.update(&backlogged, 3_000);
        assert!(decision.changed);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn presentation_lag_steps_down_even_with_a_low_median() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let lagging = Measurements {
            decode_p50_ms: 10,
            decode_p95_ms: 25,
            presented_fps: 40,
            ..good()
        };
        assert!(!policy.update(&lagging, 1_000).changed);
        assert!(!policy.update(&lagging, 2_000).changed);
        let decision = policy.update(&lagging, 3_000);
        assert!(decision.changed);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn a_failed_higher_mode_is_not_retried_immediately() {
        let mut policy = settled(caps(60), Intent::Quality);
        let (mut now, _) = feed_good(&mut policy, 1_000, 10);
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().fps, 60);

        let overloaded = Measurements {
            decode_p50_ms: 25,
            decode_p95_ms: 25,
            ..good()
        };
        // One overloaded sample is a blip; the second consecutive one steps
        // back down (plan 11's two-sample rule).
        now += 1_000;
        assert!(!policy.update(&overloaded, now).changed);
        now += 1_000;
        let decision = policy.update(&overloaded, now);
        assert!(decision.changed);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);

        // The failed 1440p mode must stay blocked instead of being retried
        // every few seconds. The block is 30 s from the step down; 25 s of
        // clean samples must not lift it.
        for _ in 0..25 {
            now += 1_000;
            assert!(!policy.update(&good(), now).changed);
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn ipad_balanced_profile_holds_1080p60() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let measured = Measurements {
            decode_p95_ms: 13,
            ..good()
        };
        for step in 1..=20_u64 {
            assert!(!policy.update(&measured, step * 1_000).changed);
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn resume_at_blocks_an_immediate_climb_back() {
        let mode = Mode {
            width: 1920,
            height: 1080,
            fps: 30,
            codec: Codec::Hevc,
            cq: 84,
            bitrate_cap_bps: 8_000_000,
        };
        let mut policy = Policy::resume_at(caps(60), Intent::Balanced, mode, 0).unwrap();
        assert_eq!(policy.mode(), mode);
        for step in 1..=20_u64 {
            assert!(!policy.update(&good(), step * 1_000).changed);
        }
        assert_eq!(policy.mode(), mode);
    }

    #[test]
    fn jitter_without_sustained_pressure_does_not_step_down() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let jittery = Measurements {
            decode_p50_ms: 10,
            decode_p95_ms: 25,
            ..good()
        };
        for step in 1..=20_u64 {
            assert!(!policy.update(&jittery, step * 1_000).changed);
        }
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn ipad_quality_profile_settles_at_1440p30() {
        let mut policy = settled(caps(60), Intent::Quality);
        let mut now = 0;
        // Ramp up with a decode time that is fast enough for each rung.
        for _ in 0..25 {
            now += 1_000;
            let decode = if policy.mode().width >= 2560 { 13 } else { 8 };
            let measured = Measurements {
                decode_p95_ms: decode,
                ..good()
            };
            let _ = policy.update(&measured, now);
        }
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().fps, 60);

        // The measured iPad decode time at 1440p60 is about 25 ms.
        for _ in 0..10 {
            now += 1_000;
            let measured = Measurements {
                decode_p50_ms: 25,
                decode_p95_ms: 25,
                ..good()
            };
            let _ = policy.update(&measured, now);
        }
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn decode_pressure_drops_frame_rate_before_resolution() {
        let mut policy = settled(caps(60), Intent::Balanced);
        assert!(!policy.update(&stressed(), 1_000).changed);
        assert!(!policy.update(&stressed(), 2_000).changed);
        let decision = policy.update(&stressed(), 3_000);
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::DecodePressure);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn latency_drops_resolution_before_frame_rate() {
        let mut policy = settled(caps(120), Intent::Latency);
        assert_eq!(policy.mode().fps, 60);
        policy.update(&stressed(), 1_000);
        policy.update(&stressed(), 2_000);
        let decision = policy.update(&stressed(), 3_000);
        assert!(decision.changed);
        // The intent is that a stressed game stream sheds pixels, never frame
        // rate. On a 120 Hz panel with no host cap the next cheaper rung is
        // 720p120 rather than 720p60, which still satisfies that: the frame
        // rate did not fall.
        assert!(policy.mode().width < 1920);
        assert!(
            policy.mode().fps >= 60,
            "a latency step down must not cost frame rate, got {} fps",
            policy.mode().fps
        );
    }

    #[test]
    fn saver_drops_resolution_before_frame_rate() {
        let mut policy = settled(caps(60), Intent::Saver);
        assert_eq!(policy.mode().width, 1280);
        policy.update(&stressed(), 1_000);
        policy.update(&stressed(), 2_000);
        let decision = policy.update(&stressed(), 3_000);
        assert!(decision.changed);
        assert_eq!(policy.mode().width, 960);
        assert_eq!(policy.mode().fps, 60);
    }

    #[test]
    fn thermal_pressure_drops_to_30_fps() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let hot = Measurements {
            thermal: Thermal::Serious,
            ..good()
        };
        assert!(!policy.update(&hot, 1_000).changed);
        let decision = policy.update(&hot, 3_000);
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::Thermal);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn low_power_is_reported_as_its_own_reason() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let low = Measurements {
            low_power: true,
            ..good()
        };
        assert!(!policy.update(&low, 1_000).changed);
        let decision = policy.update(&low, 3_000);
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::LowPower);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn network_stress_blocks_recovery_without_changing_resolution() {
        let mut policy = settled(caps(60), Intent::Quality);
        let lossy = Measurements {
            loss_ppm: 120_000,
            ..good()
        };
        for step in 1..=20_u64 {
            let decision = policy.update(&lossy, step * 1_000);
            assert!(!decision.changed);
            assert_eq!(decision.reason, Reason::NetworkStress);
        }
        assert_eq!(policy.mode().width, 2560);
        assert_eq!(policy.mode().fps, 30);
    }

    #[test]
    fn updates_inside_the_sample_interval_are_ignored() {
        let mut policy = settled(caps(60), Intent::Balanced);
        assert!(!policy.update(&stressed(), 1_000).changed);
        assert!(!policy.update(&stressed(), 1_500).changed);
        assert!(!policy.update(&stressed(), 2_000).changed);
        assert!(!policy.update(&stressed(), 2_900).changed);
        let decision = policy.update(&stressed(), 3_000);
        assert!(decision.changed);
    }

    #[test]
    fn hevc_is_preferred_when_it_supports_the_mode() {
        let policy = settled(caps(60), Intent::Balanced);
        assert_eq!(policy.mode().codec, Codec::Hevc);
    }

    #[test]
    fn h264_is_used_when_hevc_cannot_decode_the_mode() {
        let mut capabilities = caps(60);
        capabilities.hevc = Some(CodecCapability {
            hardware: true,
            max_width: 1280,
            max_height: 720,
            max_fps: 60,
        });
        let policy = settled(capabilities, Intent::Balanced);
        assert_eq!(policy.mode().width, 1920);
        assert_eq!(policy.mode().codec, Codec::H264);
    }

    #[test]
    fn changing_intent_rebuilds_to_its_safe_start() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let decision = policy.set_intent(Intent::Saver).unwrap();
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::IntentChanged);
        assert_eq!(policy.mode().width, 1280);
        assert_eq!(policy.mode().cq, 72);
        assert_eq!(policy.mode().bitrate_cap_bps, 4_000_000);
    }

    #[test]
    fn codec_fallback_rebuilds_without_a_reconnect() {
        let mut policy = settled(caps(60), Intent::Balanced);
        let mut capabilities = caps(60);
        capabilities.hevc = None;
        let decision = policy.set_capabilities(capabilities).unwrap();
        assert!(decision.changed);
        assert_eq!(decision.reason, Reason::CapabilitiesChanged);
        assert_eq!(policy.mode().codec, Codec::H264);
    }

    #[test]
    fn no_supported_mode_is_an_error() {
        let capabilities = Capabilities {
            display_hz: 60,
            h264: None,
            hevc: None,
        };
        assert_eq!(
            Policy::new(capabilities, Intent::Balanced).unwrap_err(),
            PolicyError::NoSupportedMode
        );
    }

    // ---- Phase 3 plan 08 M1: the host's frame-rate ceiling ----------------

    #[test]
    fn a_120_hz_screen_on_a_60_hz_host_tops_out_at_60() {
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(Some(60)).unwrap();

        assert!(
            policy.ladder.iter().all(|mode| mode.fps <= 60),
            "a 60 Hz host must not be asked for 120 fps: {:?}",
            policy.ladder
        );
        assert!(policy.host_display_limited());
    }

    #[test]
    fn a_120_hz_screen_on_a_120_hz_host_reaches_120() {
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(Some(120)).unwrap();

        assert!(
            policy.ladder.iter().any(|mode| mode.fps == 120),
            "a 120 Hz host and screen must offer 120 fps: {:?}",
            policy.ladder
        );
        assert!(!policy.host_display_limited());
    }

    #[test]
    fn moving_to_a_60_hz_screen_rebuilds_the_ladder() {
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(Some(120)).unwrap();
        assert!(policy.ladder.iter().any(|mode| mode.fps == 120));

        let decision = policy.set_capabilities(caps_hz(60, 120)).unwrap();

        assert!(
            policy.ladder.iter().all(|mode| mode.fps <= 60),
            "a window moved to a 60 Hz screen must stop asking for 120 fps: {:?}",
            policy.ladder
        );
        assert_eq!(decision.reason, Reason::CapabilitiesChanged);
        // The host is no longer the limit: the screen is.
        assert!(!policy.host_display_limited());
    }

    #[test]
    fn a_host_that_says_nothing_is_not_a_limit() {
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(None).unwrap();

        assert!(policy.ladder.iter().any(|mode| mode.fps == 120));
        assert!(!policy.host_display_limited());
        assert_eq!(policy.host_max_fps(), None);
    }

    #[test]
    fn a_host_ceiling_of_zero_is_not_a_ceiling() {
        // A host that advertised `maxFps: 0` is saying nothing, not "no frames".
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(Some(0)).unwrap();

        assert_eq!(policy.host_max_fps(), None);
        assert!(policy.ladder.iter().any(|mode| mode.fps == 120));
    }

    #[test]
    fn the_host_ceiling_does_not_raise_a_slow_screen() {
        let mut policy = settled(caps_hz(60, 120), Intent::Latency);
        policy.set_host_max_fps(Some(240)).unwrap();

        assert!(
            policy.ladder.iter().all(|mode| mode.fps <= 60),
            "a 240 Hz host cannot make a 60 Hz screen show 240 fps: {:?}",
            policy.ladder
        );
        assert!(!policy.host_display_limited());
    }

    #[test]
    fn setting_the_same_ceiling_twice_holds() {
        let mut policy = settled(caps_hz(120, 120), Intent::Latency);
        policy.set_host_max_fps(Some(60)).unwrap();
        let decision = policy.set_host_max_fps(Some(60)).unwrap();

        assert!(!decision.changed);
        assert_eq!(decision.reason, Reason::Hold);
    }
}
