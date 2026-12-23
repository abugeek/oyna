//! The sounds of a Drop, made here so every app plays the same ones: two
//! plucked dutar strings a fifth apart, a breath of air, a soft thud.
//!
//! The two devices share the first chord: each plays its own string loudest.

use std::f32::consts::{PI, TAU};

use crate::scene::{DropCue, DropSide};

/// Mono, 16 bits.
pub const SOUND_RATE: u32 = 48_000;
const RATE: f32 = 48_000.0;

const D4: f32 = 293.7;
const A4: f32 = 440.0;
const D5: f32 = 587.3;
const A5: f32 = 880.0;

struct Mix {
    samples: Vec<f32>,
    /// Always the same noise, so a sound never surprises.
    seed: u32,
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // Everything here is under two and a half seconds of samples.
impl Mix {
    fn new(seconds: f32) -> Self {
        Self {
            samples: vec![0.0; (seconds * RATE) as usize],
            seed: 7,
        }
    }

    fn noise(&mut self) -> f32 {
        self.seed = self
            .seed
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.seed >> 16) as f32 / 32_768.0 - 1.0
    }

    /// A plucked string (Karplus and Strong).
    fn string(&mut self, pitch: f32, volume: f32, wait: f32) {
        let period = (RATE / pitch).round() as usize;
        let mut string = Vec::with_capacity(period + 1);
        let mut soft = 0.0;
        for _ in 0..=period {
            soft += (self.noise() - soft) * 0.55;
            string.push(soft);
        }
        let start = (wait * RATE) as usize;
        for (i, out) in self.samples.iter_mut().skip(start).enumerate() {
            let (a, b) = (i % (period + 1), (i + 1) % (period + 1));
            let value = string[a];
            *out += value * volume;
            string[a] = f32::midpoint(value, string[b]) * 0.9965;
        }
    }

    /// Air moving past, rising when the photo leaves.
    fn air(&mut self, volume: f32, up: bool) {
        let (from, to): (f32, f32) = if up { (380.0, 2200.0) } else { (1900.0, 420.0) };
        let length = (0.5 * RATE) as usize;
        let (mut low, mut band) = (0.0, 0.0);
        for i in 0..length.min(self.samples.len()) {
            let share = i as f32 / length as f32;
            let pitch = from * (to / from).powf((share / 0.9).min(1.0));
            let f = 2.0 * (PI * pitch / RATE).sin();
            let input = self.noise() * (PI * share).sin().powi(2);
            low += f * band;
            let high = input - low - band / 1.2;
            band += f * high;
            self.samples[i] += band * volume;
        }
    }

    fn thud(&mut self) {
        let mut turn = 0.0;
        for (i, out) in self
            .samples
            .iter_mut()
            .take((0.26 * RATE) as usize)
            .enumerate()
        {
            let t = i as f32 / RATE;
            let pitch = 130.0 * (48.0_f32 / 130.0).powf((t / 0.16).min(1.0));
            turn += TAU * pitch / RATE;
            *out += turn.sin() * 0.5 * 0.002_f32.powf(t / 0.24);
        }
    }

    fn finish(mut self) -> Vec<i16> {
        // No click at the end, whatever is still ringing.
        let tail = (0.05 * RATE) as usize;
        for (i, sample) in self.samples.iter_mut().rev().take(tail).enumerate() {
            *sample *= i as f32 / tail as f32;
        }
        self.samples
            .iter()
            .map(|sample| (sample * 0.7).clamp(-1.0, 1.0) * f32::from(i16::MAX))
            .map(|sample| sample as i16)
            .collect()
    }
}

/// What `cue` sounds like on this side, or `None` when it is only felt.
#[must_use]
pub fn sound(cue: DropCue, side: DropSide) -> Option<Vec<i16>> {
    let sender = side == DropSide::Sender;
    let mut mix;
    match cue {
        DropCue::Tick | DropCue::Grab => return None,
        DropCue::Meet => {
            let (low, high) = if sender { (0.42, 0.14) } else { (0.16, 0.38) };
            mix = Mix::new(1.6);
            mix.string(D4, low, 0.0);
            mix.string(A4, high, 0.07);
        }
        DropCue::Part => {
            mix = Mix::new(0.5);
            mix.air(0.12, false);
        }
        DropCue::Send => {
            mix = Mix::new(0.5);
            mix.air(0.4, true);
        }
        DropCue::Land => {
            mix = Mix::new(2.4);
            mix.thud();
            mix.string(D4, 0.4, 0.02);
            mix.string(A4, 0.34, 0.1);
            mix.string(D5, 0.36, 0.18);
        }
        DropCue::Saved => {
            mix = Mix::new(1.4);
            mix.string(A5, if sender { 0.1 } else { 0.14 }, 0.0);
        }
        DropCue::Back => {
            mix = Mix::new(1.2);
            mix.air(0.2, false);
            mix.string(220.0, 0.25, 0.0);
        }
    }
    Some(mix.finish())
}

/// One second of the low hum while the devices sense each other. It joins its
/// own start, so it can be played in a loop.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn hum() -> Vec<i16> {
    (0..SOUND_RATE)
        .map(|i| {
            let t = i as f32 / RATE;
            // Whole numbers of waves in a second.
            let wave = |pitch: f32| (TAU * (pitch * t).fract()).sin();
            let sum = wave(147.0) + 0.25 * wave(294.0) + 0.5 * wave(220.0) + 0.4 * wave(294.0);
            (sum * 0.07 * f32::from(i16::MAX)) as i16
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn every_sound_is_heard_and_ends_quietly() {
        for cue in [
            DropCue::Meet,
            DropCue::Part,
            DropCue::Send,
            DropCue::Land,
            DropCue::Saved,
            DropCue::Back,
        ] {
            for side in [DropSide::Sender, DropSide::Receiver] {
                let samples = sound(cue, side).unwrap();
                let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
                assert!((300..32_767).contains(&peak), "{cue:?} {side:?}: {peak}");
                assert!(
                    samples.last().unwrap().unsigned_abs() < 100,
                    "{cue:?} clicks"
                );
            }
        }
        assert!(sound(DropCue::Tick, DropSide::Sender).is_none());
    }

    #[test]
    fn a_string_sounds_at_its_pitch() {
        let mut mix = Mix::new(1.0);
        mix.string(A4, 1.0, 0.0);
        let tail = &mix.samples[24_000..];
        let score = |lag: usize| -> f32 { tail.windows(lag + 1).map(|w| w[0] * w[lag]).sum() };
        let best = (80..200)
            .max_by(|a, b| score(*a).total_cmp(&score(*b)))
            .unwrap();
        assert!((108..=111).contains(&best), "{best}");
    }

    #[test]
    fn the_hum_loops_without_a_step() {
        let samples = hum();
        let step = i32::from(samples[0]) - i32::from(*samples.last().unwrap());
        let usual = i32::from(samples[1]) - i32::from(samples[0]);
        assert!((step - usual).abs() < 40, "{step} {usual}");
    }
}
