//! The audio playout target a viewer holds, per session mode (plan 12 M2).
//!
//! In game mode a gunshot and its muzzle flash have to feel simultaneous, so
//! the viewer holds as little audio as the link allows: two frame durations
//! plus the jitter it actually measured, floored at 15 ms so a calm link does
//! not underrun, and capped at 40 ms so a bad link does not turn into a
//! half-second of delay. Desk mode keeps whatever target it already had — a
//! desktop session is not latency-critical and a larger hold is more forgiving
//! of a busy machine.
//!
//! The rule is here rather than in each viewer so all four cannot drift apart,
//! and so it can be tested against recorded arrival traces instead of a live
//! link.

use oyna_protocol::SessionMode;

/// The smallest game-mode target: below this a calm link underruns.
pub const GAME_FLOOR_MS: u32 = 15;
/// The largest game-mode target: above this the delay is audible.
pub const GAME_CEILING_MS: u32 = 40;
/// How many frame durations the target covers.
///
/// Two, not one: a single frame of slack means every packet that arrives one
/// frame late is a gap, and Opus concealment on every other packet is worse
/// than 10 ms of delay.
pub const FRAME_DURATIONS: u32 = 2;
/// The percentile of measured jitter the target covers.
pub const JITTER_PERCENTILE: f64 = 0.95;

/// A sliding window of arrival excess, in microseconds.
///
/// Samples land in 1 ms buckets in a fixed ring and the percentile walks a
/// histogram, so a packet never sorts or allocates. The window is measured in
/// packets: 200 is about two seconds at 10 ms frames, long enough to see a
/// burst of Wi-Fi retries and short enough to forget a one-off outage.
#[derive(Debug, Clone)]
pub struct JitterWindow {
    samples: Vec<u16>,
    histogram: Vec<u32>,
    count: usize,
    next: usize,
    bucket_us: u32,
}

impl JitterWindow {
    /// A window of `packets` samples, bucketed at `bucket_us`.
    pub fn new(packets: usize, bucket_us: u32) -> Self {
        let packets = packets.max(1);
        let bucket_us = bucket_us.max(1);
        // 512 buckets is 512 ms of excess at 1 ms; anything beyond that is an
        // outage, not jitter, and belongs in the same top bucket.
        let buckets = 512;
        Self {
            samples: vec![0; packets],
            histogram: vec![0; buckets],
            count: 0,
            next: 0,
            bucket_us,
        }
    }

    /// How many samples the window holds.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the window is empty.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Adds one arrival excess, in microseconds.
    pub fn add(&mut self, excess_us: u32) {
        let top = (self.histogram.len() - 1) as u32;
        let bucket = (excess_us / self.bucket_us).min(top) as u16;
        if self.count == self.samples.len() {
            let old = self.samples[self.next];
            self.histogram[old as usize] = self.histogram[old as usize].saturating_sub(1);
        } else {
            self.count += 1;
        }
        self.samples[self.next] = bucket;
        self.histogram[bucket as usize] += 1;
        self.next = (self.next + 1) % self.samples.len();
    }

    /// The `fraction` percentile of the window, in microseconds.
    pub fn percentile_us(&self, fraction: f64) -> u32 {
        if self.count == 0 {
            return 0;
        }
        let fraction = fraction.clamp(0.0, 1.0);
        // The window is a few hundred samples, so the product is exact in f64
        // and the cast cannot lose a sign.
        #[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
        let rank = ((self.count - 1) as f64 * fraction) as usize;
        let mut cumulative = 0usize;
        for (bucket, hits) in self.histogram.iter().enumerate() {
            cumulative += *hits as usize;
            if cumulative > rank {
                return bucket as u32 * self.bucket_us;
            }
        }
        (self.histogram.len() - 1) as u32 * self.bucket_us
    }

    /// Forgets every sample.
    pub fn clear(&mut self) {
        if self.count == 0 {
            return;
        }
        self.samples.fill(0);
        self.histogram.fill(0);
        self.count = 0;
        self.next = 0;
    }
}

impl Default for JitterWindow {
    fn default() -> Self {
        Self::new(200, 1_000)
    }
}

/// The audio playout target, per mode.
///
/// The viewer feeds it the excess transit of each audio packet and asks for the
/// target; the answer is in milliseconds because that is what every platform's
/// audio API takes.
#[derive(Debug, Clone)]
pub struct AudioTarget {
    desk_ms: u32,
    window: JitterWindow,
    frame_duration_us: u32,
}

impl AudioTarget {
    /// A target that keeps `desk_ms` in desk mode.
    pub fn new(desk_ms: u32) -> Self {
        Self {
            desk_ms,
            window: JitterWindow::default(),
            frame_duration_us: 20_000,
        }
    }

    /// The target desk mode keeps, unchanged.
    pub fn desk_ms(&self) -> u32 {
        self.desk_ms
    }

    /// Records one packet's arrival excess, in microseconds.
    pub fn observe(&mut self, excess_us: u32) {
        self.window.add(excess_us);
    }

    /// The frame duration the host is sending, in microseconds.
    ///
    /// The host puts this on the wire per packet, so a viewer learns it rather
    /// than assuming 20 ms: game mode sends 10 ms frames.
    pub fn set_frame_duration_us(&mut self, us: u32) {
        if us > 0 {
            self.frame_duration_us = us;
        }
    }

    /// The frame duration in use, in microseconds.
    pub fn frame_duration_us(&self) -> u32 {
        self.frame_duration_us
    }

    /// The measured jitter p95, in microseconds.
    pub fn jitter_p95_us(&self) -> u32 {
        self.window.percentile_us(JITTER_PERCENTILE)
    }

    /// The target to hold in `mode`, in milliseconds.
    ///
    /// Desk mode is unchanged. Game mode is two frame durations plus the
    /// measured p95, floored and capped.
    pub fn target_ms(&self, mode: SessionMode) -> u32 {
        match mode {
            SessionMode::Desk => self.desk_ms,
            SessionMode::Game => {
                let frames_ms = self.frame_duration_us.saturating_mul(FRAME_DURATIONS) / 1_000;
                let jitter_ms = self.jitter_p95_us() / 1_000;
                frames_ms
                    .saturating_add(jitter_ms)
                    .clamp(GAME_FLOOR_MS, GAME_CEILING_MS)
            }
        }
    }

    /// Forgets the measurements, keeping the desk target and frame duration.
    pub fn reset(&mut self) {
        self.window.clear();
    }
}

impl Default for AudioTarget {
    fn default() -> Self {
        Self::new(50)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A recorded arrival trace: 10 ms Opus frames over a 2.4 GHz link with a
    /// burst of retries in the middle. Each value is the packet's transit above
    /// the session baseline, in microseconds.
    ///
    /// The first 40 packets are calm (0-2 ms), then a 12-packet burst of
    /// 8-14 ms as the radio retries, then calm again.
    const RECORDED_TRACE_US: [u32; 60] = [
        400, 900, 300, 1_100, 600, 200, 800, 500, 1_000, 700, 300, 900, 400, 1_200, 600, 200, 700,
        500, 900, 300, 1_000, 800, 400, 600, 1_100, 500, 300, 900, 700, 200, 800, 600, 1_000, 400,
        900, 500, 300, 700, 1_100, 600, 8_000, 9_500, 11_000, 12_500, 14_000, 13_000, 10_500,
        9_000, 8_500, 11_500, 12_000, 13_500, 10_000, 9_500, 8_000, 700, 500, 900, 400, 1_000,
    ];

    fn fed(mode_frame_us: u32, trace: &[u32]) -> AudioTarget {
        let mut target = AudioTarget::new(50);
        target.set_frame_duration_us(mode_frame_us);
        for excess in trace {
            target.observe(*excess);
        }
        target
    }

    #[test]
    fn desk_mode_keeps_its_own_target() {
        let target = fed(10_000, &RECORDED_TRACE_US);
        assert_eq!(target.target_ms(SessionMode::Desk), 50);
    }

    #[test]
    fn a_calm_link_gets_the_floor() {
        // 10 ms frames, 1 ms of jitter: 20 + 1 = 21, above the floor.
        let target = fed(
            10_000,
            &[500, 900, 300, 1_100, 600, 200, 800, 500, 1_000, 700],
        );
        assert_eq!(target.target_ms(SessionMode::Game), 21);
    }

    #[test]
    fn a_link_with_no_jitter_at_all_still_gets_the_floor() {
        // 5 ms frames and no jitter would be 10 ms, below the floor.
        let target = fed(5_000, &[0; 20]);
        assert_eq!(target.target_ms(SessionMode::Game), GAME_FLOOR_MS);
    }

    #[test]
    fn the_recorded_burst_raises_the_target_by_its_p95() {
        let target = fed(10_000, &RECORDED_TRACE_US);
        // 2 x 10 ms frames + a p95 of 12 ms.
        assert_eq!(target.jitter_p95_us(), 12_000);
        assert_eq!(target.target_ms(SessionMode::Game), 32);
    }

    #[test]
    fn a_bad_link_is_capped_at_the_ceiling() {
        // 20 ms frames and 40 ms of jitter would be 80 ms; the cap is 40.
        let target = fed(20_000, &[40_000; 20]);
        assert_eq!(target.target_ms(SessionMode::Game), GAME_CEILING_MS);
    }

    #[test]
    fn ten_millisecond_frames_hold_less_than_twenty() {
        let ten = fed(10_000, &RECORDED_TRACE_US);
        let twenty = fed(20_000, &RECORDED_TRACE_US);
        assert!(ten.target_ms(SessionMode::Game) < twenty.target_ms(SessionMode::Game));
    }

    #[test]
    fn the_frame_duration_is_learned_from_the_wire() {
        let mut target = AudioTarget::new(50);
        assert_eq!(target.frame_duration_us(), 20_000);
        target.set_frame_duration_us(10_000);
        assert_eq!(target.frame_duration_us(), 10_000);
        // A zero would divide the target to nothing; it is refused.
        target.set_frame_duration_us(0);
        assert_eq!(target.frame_duration_us(), 10_000);
    }

    #[test]
    fn an_empty_window_is_no_jitter_not_a_panic() {
        let mut target = AudioTarget::new(50);
        target.set_frame_duration_us(10_000);
        assert_eq!(target.jitter_p95_us(), 0);
        assert_eq!(target.target_ms(SessionMode::Game), 20);
    }

    #[test]
    fn the_window_forgets_an_old_outage() {
        let mut target = AudioTarget::new(50);
        target.set_frame_duration_us(10_000);
        for _ in 0..200 {
            target.observe(30_000);
        }
        assert_eq!(target.target_ms(SessionMode::Game), GAME_CEILING_MS);
        // Two seconds of calm at 10 ms frames is the whole window.
        for _ in 0..200 {
            target.observe(500);
        }
        assert_eq!(target.target_ms(SessionMode::Game), 20);
    }

    #[test]
    fn a_reset_returns_to_the_floor() {
        let mut target = fed(10_000, &RECORDED_TRACE_US);
        assert_eq!(target.target_ms(SessionMode::Game), 32);
        target.reset();
        assert_eq!(target.jitter_p95_us(), 0);
        assert_eq!(target.target_ms(SessionMode::Game), 20);
        // The desk target and the frame duration survive a reset: they are
        // settings, not measurements.
        assert_eq!(target.target_ms(SessionMode::Desk), 50);
        assert_eq!(target.frame_duration_us(), 10_000);
    }

    #[test]
    fn the_percentile_is_the_value_at_that_rank() {
        let mut window = JitterWindow::new(100, 1_000);
        for value in 1..=100u32 {
            window.add(value * 1_000);
        }
        assert_eq!(window.len(), 100);
        assert_eq!(window.percentile_us(0.0), 1_000);
        assert_eq!(window.percentile_us(0.5), 50_000);
        assert_eq!(window.percentile_us(0.95), 95_000);
        assert_eq!(window.percentile_us(1.0), 100_000);
    }

    #[test]
    fn the_window_keeps_only_its_newest_samples() {
        let mut window = JitterWindow::new(10, 1_000);
        for _ in 0..10 {
            window.add(50_000);
        }
        assert_eq!(window.len(), 10);
        for _ in 0..10 {
            window.add(1_000);
        }
        assert_eq!(window.len(), 10);
        assert_eq!(window.percentile_us(0.95), 1_000);
    }

    #[test]
    fn an_outage_lands_in_the_top_bucket_rather_than_overflowing() {
        let mut window = JitterWindow::new(10, 1_000);
        window.add(u32::MAX);
        assert_eq!(window.percentile_us(0.95), 511_000);
    }
}
