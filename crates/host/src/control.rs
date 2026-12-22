//! Viewer control messages that retarget the encoder, and the two small wire
//! conversions the session loop needs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_protocol::{CONTROL_REQUEST_KEYFRAME, CONTROL_SET_BITRATE, CONTROL_SET_FPS, ControlEvent};
use oyna_transport::ThreadedSender;

use crate::backend::CaptureHandle;

/// The host's ceiling for the two controls a viewer may retarget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlLimits {
    /// Highest frame rate the host accepts (`--fps`).
    pub fps: u32,
    /// Highest bitrate the host accepts (`--bitrate`).
    pub bitrate_kbps: u32,
}

/// Shortest gap between two keyframes a viewer without control can cause.
pub const LIMITED_KEYFRAME_INTERVAL: Duration = Duration::from_millis(500);

/// Rate-limits the keyframe requests of a viewer that has no control: a
/// watcher, a controller-only guest, or a one-off visitor still waiting.
///
/// A request inside the interval is held, not refused: on a still screen the
/// viewer may never repeat it, and its picture would stay broken.
#[derive(Debug, Default)]
pub struct KeyframeGate {
    pending: bool,
    last: Option<Instant>,
}

impl KeyframeGate {
    /// Records a request; any number of them become one keyframe.
    pub fn request(&mut self) {
        self.pending = true;
    }

    /// Whether to encode a keyframe at `now`. Takes the request when it does.
    pub fn take_due(&mut self, now: Instant) -> bool {
        let due = self.pending
            && self.last.is_none_or(|last| {
                now.saturating_duration_since(last) >= LIMITED_KEYFRAME_INTERVAL
            });
        if due {
            self.pending = false;
            self.last = Some(now);
        }
        due
    }
}

/// The encoder target the engine believes is latched.
///
/// The engine keeps this mirror next to the capture handle so "did anything
/// change?" is decided once, in engine code: an ABR rung that only changes FEC
/// parity must not restart the encoder, because the restart sends an IDR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderTarget {
    width: u32,
    height: u32,
    bitrate_bps: u32,
    fps: u32,
}

impl EncoderTarget {
    /// The target a session starts with.
    #[must_use]
    pub const fn new(width: u32, height: u32, bitrate_bps: u32, fps: u32) -> Self {
        Self {
            width,
            height,
            bitrate_bps,
            fps,
        }
    }

    /// Current encoded width.
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// Current encoded height.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }

    /// Current bitrate in bits per second.
    #[must_use]
    pub const fn bitrate_bps(self) -> u32 {
        self.bitrate_bps
    }

    /// Current frame rate.
    #[must_use]
    pub const fn fps(self) -> u32 {
        self.fps
    }

    /// Latches an ABR rung. Returns false when it equals the current target, so
    /// the caller neither reconfigures the encoder nor logs a restart.
    pub fn store(&mut self, width: u32, height: u32, bitrate_bps: u32) -> bool {
        if self.width == width && self.height == height && self.bitrate_bps == bitrate_bps {
            return false;
        }
        self.width = width;
        self.height = height;
        self.bitrate_bps = bitrate_bps;
        true
    }

    /// Latches a bitrate requested by control 8.
    pub fn store_bitrate(&mut self, bitrate_bps: u32) {
        self.bitrate_bps = bitrate_bps;
    }

    /// Latches a frame rate requested by control 9.
    pub fn store_fps(&mut self, fps: u32) {
        self.fps = fps;
    }
}

/// Applies the three controls that retarget the encoder.
///
/// `CONTROL_REQUEST_CAPABILITIES`, `CONTROL_AUDIO` and `CONTROL_CLIPBOARD_READ`
/// are handled by the session loop because they touch its queues.
pub fn handle_control(
    event: ControlEvent,
    capture: Option<&mut (dyn CaptureHandle + '_)>,
    target: &mut EncoderTarget,
    sender: Option<&Arc<ThreadedSender>>,
    limits: ControlLimits,
) {
    match event.command {
        CONTROL_REQUEST_KEYFRAME => {
            if let Some(capture) = capture {
                capture.request_keyframe();
            }
        }
        CONTROL_SET_BITRATE => {
            let kbps = event.value.clamp(1_000, limits.bitrate_kbps.max(1_000));
            let bps = kbps.saturating_mul(1_000);
            target.store_bitrate(bps);
            if let Some(capture) = capture {
                capture.set_bitrate_bps(bps);
            }
            if let Some(sender) = sender
                && let Err(error) = sender.set_bitrate(bps)
            {
                tracing::warn!(?error, "client bitrate request rejected by sender");
            }
            tracing::info!(
                requested_kbps = kbps,
                current_kbps = limits.bitrate_kbps,
                "client requested a new bitrate; restarting the encoder"
            );
        }
        CONTROL_SET_FPS => {
            let requested = set_fps(event.value, capture, target);
            tracing::info!(
                requested,
                current = limits.fps,
                "client requested a new frame rate; the encoder will reconfigure"
            );
        }
        _ => {}
    }
}

/// Retargets the encoder to `fps` and returns the rate it settled on.
///
/// A viewer asking for a rate and the screen showing the session changing its
/// rate both end up here, so there is one clamp and one reconfigure path.
pub fn set_fps(
    fps: u32,
    capture: Option<&mut (dyn CaptureHandle + '_)>,
    target: &mut EncoderTarget,
) -> u32 {
    let fps = fps.clamp(1, 240);
    target.store_fps(fps);
    if let Some(capture) = capture {
        capture.set_fps(fps);
    }
    fps
}

/// Fits a requested maximum into the display's native pixel size.
///
/// A zero cap means "native display size". The result is always even and at
/// most the native size: 1440p content must come from a 1440p desktop, never
/// from stretched 1080p pixels.
#[must_use]
// Both dimensions are positive and the ratio of two positive sizes is
// positive, so the rounded result can never be negative.
#[allow(clippy::cast_sign_loss)]
pub fn fit_size(
    pixel_width: u32,
    pixel_height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    let pixel_width = pixel_width.max(2);
    let pixel_height = pixel_height.max(2);
    let cap_width = if max_width > 0 {
        max_width.min(pixel_width)
    } else {
        pixel_width
    };
    let cap_height = if max_height > 0 {
        max_height.min(pixel_height)
    } else {
        pixel_height
    };
    let mut width = cap_width.max(2);
    let mut height =
        (f64::from(width) * f64::from(pixel_height) / f64::from(pixel_width)).round() as u32;
    if height > cap_height {
        height = cap_height.max(2);
        width =
            (f64::from(height) * f64::from(pixel_width) / f64::from(pixel_height)).round() as u32;
    }
    (width.max(2) & !1, height.max(2) & !1)
}

/// Scales a negotiated dimension by an ABR rung while keeping it even.
pub fn scaled_dimension(base: u32, percent: u8) -> u32 {
    let percent = u32::from(percent.clamp(50, 100));
    (base.saturating_mul(percent) / 100).max(2) & !1
}

/// Converts an OynaStream mouse button mask (1 left, 2 right, 4 middle) to the
/// VNC convention the input backends use (1 left, 2 middle, 4 right). Passing
/// the mask through unchanged swapped right and middle clicks.
pub fn rfb_buttons(buttons: u8) -> u8 {
    (buttons & 1) | ((buttons & 2) << 1) | ((buttons & 4) >> 1) | (buttons & !7)
}
