//! What a decoder was measured at, so the policy never asks for more (plan 08 M6).
//!
//! A decoder's advertised frame rate is a capability range, not a measurement:
//! a phone that says it does 120 fps at 1080p may do 90 with a game's bitrate
//! and its own thermal budget. The viewer measures the decoder once, at session
//! start, and remembers the result per codec and size; the policy then asks for
//! a rate the decoder has actually shown it can keep up with.
//!
//! The measurement is cached per device, in app storage, because it is a
//! property of the hardware and not of the session.

use serde::{Deserialize, Serialize};

/// The schema version this budget was written with.
pub const BUDGET_VERSION: u8 = 1;

/// The lowest rate worth recording.
pub const MIN_FPS: u32 = 24;

/// The highest rate worth recording. Above this the measurement is a mistake.
pub const MAX_FPS: u32 = 480;

/// How many frames a warm-up must see before its result is trusted.
///
/// A warm-up that decoded three frames measured the setup cost, not the
/// throughput.
pub const MIN_WARM_UP_FRAMES: u32 = 10;

/// The share of a measured rate the policy will ask for.
///
/// A measurement is a best case: a game's frames are not uniform, and a decoder
/// that measured exactly 120 fps cannot sustain 120 with a frame that takes
/// twice as long as the others. Nine tenths leaves room for that without
/// throwing away a rung.
pub const SAFETY_PERCENT: u32 = 90;

/// A codec, as the platform names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DecodeCodec {
    /// H.264.
    H264,
    /// HEVC.
    Hevc,
    /// AV1.
    Av1,
}

impl DecodeCodec {
    /// The wire name, for a log or a stored budget.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Av1 => "av1",
        }
    }
}

/// One decoder, at one size, measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeMeasurement {
    /// Which codec.
    pub codec: DecodeCodec,
    /// The width it was measured at.
    pub width: u32,
    /// The height it was measured at.
    pub height: u32,
    /// The rate it sustained, in frames per second.
    pub fps_max: u32,
}

/// What this device's decoders were measured at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeBudget {
    /// The schema version this budget was written with.
    pub version: u8,
    /// One entry per codec and size.
    pub entries: Vec<DecodeMeasurement>,
}

impl Default for DecodeBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl DecodeBudget {
    /// An empty budget: nothing measured yet.
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: BUDGET_VERSION,
            entries: Vec::new(),
        }
    }

    /// Records a measurement, replacing any earlier one for the same codec and
    /// size.
    ///
    /// A later measurement wins: a decoder that got slower because the phone is
    /// warm is the one that matters.
    pub fn record(&mut self, codec: DecodeCodec, width: u32, height: u32, fps_max: u32) {
        let fps_max = fps_max.clamp(MIN_FPS, MAX_FPS);
        if let Some(existing) = self
            .entries
            .iter_mut()
            .find(|entry| entry.codec == codec && entry.width == width && entry.height == height)
        {
            existing.fps_max = fps_max;
            return;
        }
        self.entries.push(DecodeMeasurement {
            codec,
            width,
            height,
            fps_max,
        });
    }

    /// What this decoder was measured at, or `None` when it has not been.
    #[must_use]
    pub fn fps_max(&self, codec: DecodeCodec, width: u32, height: u32) -> Option<u32> {
        self.entries
            .iter()
            .find(|entry| entry.codec == codec && entry.width == width && entry.height == height)
            .map(|entry| entry.fps_max)
    }

    /// Whether this decoder can be asked for `fps` at this size.
    ///
    /// An unmeasured decoder is allowed: a device we have not measured must not
    /// be blocked from streaming at all, and the first session is how it gets
    /// measured. A measured one is allowed up to [`SAFETY_PERCENT`] of what it
    /// showed.
    #[must_use]
    pub fn allows(&self, codec: DecodeCodec, width: u32, height: u32, fps: u32) -> bool {
        match self.fps_max(codec, width, height) {
            None => true,
            Some(measured) => fps <= measured.saturating_mul(SAFETY_PERCENT) / 100,
        }
    }

    /// The highest rate this decoder can be asked for, or `None` when it has
    /// not been measured.
    #[must_use]
    pub fn ceiling(&self, codec: DecodeCodec, width: u32, height: u32) -> Option<u32> {
        self.fps_max(codec, width, height)
            .map(|measured| measured.saturating_mul(SAFETY_PERCENT) / 100)
    }

    /// The rate a warm-up measured, or `None` when it did not measure one.
    ///
    /// A warm-up that saw too few frames measured the setup cost, and one that
    /// took no time measured nothing at all.
    #[must_use]
    pub fn warm_up_fps(frames: u32, elapsed_ms: u64) -> Option<u32> {
        if frames < MIN_WARM_UP_FRAMES || elapsed_ms == 0 {
            return None;
        }
        let fps = u64::from(frames).saturating_mul(1_000) / elapsed_ms;
        Some(
            u32::try_from(fps)
                .unwrap_or(MAX_FPS)
                .clamp(MIN_FPS, MAX_FPS),
        )
    }

    /// The budget as JSON, for app storage.
    ///
    /// # Errors
    ///
    /// A serialisation failure, which cannot happen for this shape.
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Reads a budget from app storage.
    ///
    /// A budget this build cannot parse is not an error the person should see:
    /// the caller falls back to [`DecodeBudget::new`], which allows everything
    /// until the next warm-up.
    ///
    /// # Errors
    ///
    /// A parse failure, for a document that is not a budget at all.
    pub fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut budget: Self = serde_json::from_str(text)?;
        budget.version = BUDGET_VERSION;
        budget.entries.retain(|entry| entry.fps_max > 0);
        for entry in &mut budget.entries {
            entry.fps_max = entry.fps_max.clamp(MIN_FPS, MAX_FPS);
        }
        Ok(budget)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn an_unmeasured_decoder_is_allowed_everything() {
        let budget = DecodeBudget::new();
        // A device we have not measured must not be blocked from streaming at
        // all: the first session is how it gets measured.
        assert!(budget.allows(DecodeCodec::Hevc, 1920, 1080, 240));
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 1920, 1080), None);
        assert_eq!(budget.ceiling(DecodeCodec::Hevc, 1920, 1080), None);
    }

    #[test]
    fn a_measurement_is_kept_per_codec_and_size() {
        let mut budget = DecodeBudget::new();
        budget.record(DecodeCodec::Hevc, 1920, 1080, 120);
        budget.record(DecodeCodec::H264, 1920, 1080, 240);
        budget.record(DecodeCodec::Hevc, 2560, 1440, 60);
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 1920, 1080), Some(120));
        assert_eq!(budget.fps_max(DecodeCodec::H264, 1920, 1080), Some(240));
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 2560, 1440), Some(60));
        // A size that was never measured is not inferred from another.
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 1280, 720), None);
    }

    #[test]
    fn a_later_measurement_wins() {
        let mut budget = DecodeBudget::new();
        budget.record(DecodeCodec::Hevc, 1920, 1080, 120);
        // The phone is warm now, and the slower number is the one that matters.
        budget.record(DecodeCodec::Hevc, 1920, 1080, 90);
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 1920, 1080), Some(90));
        assert_eq!(budget.entries.len(), 1);
    }

    #[test]
    fn the_policy_asks_for_nine_tenths_of_what_was_measured() {
        let mut budget = DecodeBudget::new();
        budget.record(DecodeCodec::Hevc, 1920, 1080, 120);
        assert_eq!(budget.ceiling(DecodeCodec::Hevc, 1920, 1080), Some(108));
        // A decoder measured at exactly 120 cannot sustain 120 with a frame
        // that takes twice as long as the others.
        assert!(!budget.allows(DecodeCodec::Hevc, 1920, 1080, 120));
        assert!(budget.allows(DecodeCodec::Hevc, 1920, 1080, 108));
        assert!(budget.allows(DecodeCodec::Hevc, 1920, 1080, 60));
    }

    #[test]
    fn a_measurement_is_clamped_into_range() {
        let mut budget = DecodeBudget::new();
        budget.record(DecodeCodec::Av1, 1920, 1080, 0);
        assert_eq!(budget.fps_max(DecodeCodec::Av1, 1920, 1080), Some(MIN_FPS));
        budget.record(DecodeCodec::Av1, 1920, 1080, 9_000);
        assert_eq!(budget.fps_max(DecodeCodec::Av1, 1920, 1080), Some(MAX_FPS));
    }

    #[test]
    fn a_warm_up_that_saw_too_few_frames_is_not_a_measurement() {
        // Three frames measured the setup cost, not the throughput.
        assert_eq!(DecodeBudget::warm_up_fps(3, 1_000), None);
        assert_eq!(DecodeBudget::warm_up_fps(0, 1_000), None);
    }

    #[test]
    fn a_warm_up_that_took_no_time_is_not_a_measurement() {
        assert_eq!(DecodeBudget::warm_up_fps(120, 0), None);
    }

    #[test]
    fn a_warm_up_reports_the_rate_it_saw() {
        // 120 frames in one second.
        assert_eq!(DecodeBudget::warm_up_fps(120, 1_000), Some(120));
        // 60 frames in half a second.
        assert_eq!(DecodeBudget::warm_up_fps(60, 500), Some(120));
        // 30 frames in one second.
        assert_eq!(DecodeBudget::warm_up_fps(30, 1_000), Some(30));
    }

    #[test]
    fn a_warm_up_is_clamped_into_range() {
        // A decoder that claims 1000 fps is a measurement mistake, not a
        // decoder.
        assert_eq!(DecodeBudget::warm_up_fps(1_000, 1_000), Some(MAX_FPS));
        // Ten frames in ten seconds is 1 fps, which is below the floor.
        assert_eq!(DecodeBudget::warm_up_fps(10, 10_000), Some(MIN_FPS));
    }

    #[test]
    fn a_budget_survives_the_json_round_trip() {
        let mut budget = DecodeBudget::new();
        budget.record(DecodeCodec::Hevc, 1920, 1080, 120);
        budget.record(DecodeCodec::Av1, 2560, 1440, 60);
        let stored = budget.to_json().unwrap();
        let read = DecodeBudget::from_json(&stored).unwrap();
        assert_eq!(read, budget);
    }

    #[test]
    fn a_budget_that_is_not_a_budget_is_an_error() {
        assert!(DecodeBudget::from_json("not json").is_err());
    }

    #[test]
    fn a_stored_budget_is_repaired_on_read() {
        // A budget written by a build that allowed a nonsense rate.
        let text = r#"{"version":1,"entries":[
            {"codec":"hevc","width":1920,"height":1080,"fpsMax":9000},
            {"codec":"h264","width":1920,"height":1080,"fpsMax":0}
        ]}"#;
        let budget = DecodeBudget::from_json(text).unwrap();
        assert_eq!(budget.fps_max(DecodeCodec::Hevc, 1920, 1080), Some(MAX_FPS));
        // A zero is not a measurement, so it is dropped rather than clamped to
        // the floor: the decoder is unmeasured, not terrible.
        assert_eq!(budget.fps_max(DecodeCodec::H264, 1920, 1080), None);
    }

    #[test]
    fn the_codec_names_are_stable() {
        assert_eq!(DecodeCodec::H264.name(), "h264");
        assert_eq!(DecodeCodec::Hevc.name(), "hevc");
        assert_eq!(DecodeCodec::Av1.name(), "av1");
    }
}
