//! The connection dot and the plain "it's slow" hint, shared by the phones.

use std::sync::{Arc, Mutex};

use oyna_viewer::{LinkGrade, LinkHealth, LinkSample};

use crate::lock;

/// What the dot in the session bar shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LinkGradeFfi {
    /// Smooth and quick: green.
    Good,
    /// Usable with some lag: yellow.
    Fair,
    /// Hard to use: red.
    Poor,
}

impl From<LinkGrade> for LinkGradeFfi {
    fn from(grade: LinkGrade) -> Self {
        match grade {
            LinkGrade::Good => Self::Good,
            LinkGrade::Fair => Self::Fair,
            LinkGrade::Poor => Self::Poor,
        }
    }
}

/// One second of measurements.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LinkSampleFfi {
    /// Round trip in ms; negative when no ping has returned yet.
    pub rtt_ms: f64,
    /// The frame rate the session asked for.
    pub target_fps: f64,
    /// Frames shown in the last second.
    pub presented_fps: f64,
    /// Longest gap between two shown frames, in ms.
    pub longest_gap_ms: f64,
}

/// The grade with its hysteresis, one per session.
#[derive(Debug, uniffi::Object)]
pub struct LinkHealthHandle {
    inner: Mutex<LinkHealth>,
}

#[uniffi::export]
impl LinkHealthHandle {
    /// A fresh session, graded `Good` until measured otherwise.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(LinkHealth::new()),
        })
    }

    /// Applies one second and returns the grade to show.
    pub fn sample(&self, sample: LinkSampleFfi) -> LinkGradeFfi {
        lock(&self.inner)
            .sample(LinkSample {
                rtt_ms: (sample.rtt_ms >= 0.0).then_some(sample.rtt_ms),
                target_fps: sample.target_fps,
                presented_fps: sample.presented_fps,
                longest_gap_ms: sample.longest_gap_ms,
            })
            .into()
    }

    /// The grade now.
    pub fn grade(&self) -> LinkGradeFfi {
        lock(&self.inner).grade().into()
    }

    /// `true` once per session, when to say plainly that the link is slow.
    pub fn take_slow_hint(&self) -> bool {
        lock(&self.inner).take_slow_hint()
    }

    /// After a reconnect, forget the old link's readings.
    pub fn reset_after_reconnect(&self) {
        lock(&self.inner).reset_after_reconnect();
    }
}
