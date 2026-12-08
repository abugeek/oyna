//! Stateful stream mode policy state machine.

use super::ladder::{build_ladder, safe_start};
use super::{
    CLEAN_SAMPLES_TO_STEP, Capabilities, DOWN_COOLDOWN_MS, Decision, FAILED_MODE_BACKOFF_MS,
    Intent, MAX_DECODE_QUEUE, MAX_DROPPED_PER_INTERVAL, MAX_LATE_PER_INTERVAL, MIN_DWELL_MS,
    Measurements, Mode, NETWORK_LATE_GAP_MS, NETWORK_STRESS_PPM, PolicyError, Reason,
    SAMPLE_INTERVAL_MS, SETTLE_MS, STRESS_SAMPLES_TO_STEP, Thermal,
};

/// Stateful policy for one client session.
#[derive(Debug)]
pub struct Policy {
    capabilities: Capabilities,
    intent: Intent,
    pub(super) ladder: Vec<Mode>,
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
    pub(super) settle_until_ms: u64,
    /// Whether the settle window has been anchored to the first sample.
    pub(super) settled: bool,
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
        self.settled = false;
        self.settle_until_ms = 0;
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
