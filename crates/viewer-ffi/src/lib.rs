//! UniFFI surface for the shared viewer logic (Phase 3 plans 02, 05 and 06).
//!
//! The Apple and Android viewers are Swift and Kotlin, but the rules they must
//! not disagree about are Rust: the controller mapping (plan 05 M1), the
//! on-screen gamepad layout (plan 06 M1) and the Desk/Game rule table (plan 02
//! M1). Each of those already exists once in `crates/viewer` or
//! `crates/protocol`, with its own tests; this crate only carries them across
//! the FFI so a platform layer normalises its own API's values and calls in.
//!
//! Nothing media-shaped crosses this boundary. A session, its sockets and its
//! decoder stay in the platform's own code; what is shared is the arithmetic
//! that four platforms would otherwise implement four times and drift apart on.
//!
//! Every object here is `Arc`-shared and takes `&self`, so the mutable state
//! sits behind a `Mutex`. A poisoned lock is taken anyway: a panic in one call
//! must not turn every later call into a failure.

// UniFFI's generated scaffolding is FFI and uses unsafe; the hand-written code
// below does not.
#![allow(unsafe_code)]
// UniFFI methods take their arguments by value: a borrowed `&str` cannot cross
// the boundary, so `from_json(text: String)` is the shape the generator needs.
#![allow(clippy::needless_pass_by_value)]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use oyna_protocol::mode::{ModePolicy, ModeSource, SessionMode};
use oyna_viewer::touch_pad::{
    LeftStickMode, Orientation, RightSideMode, TouchControl, TouchEntry, TouchLayout,
    TouchPlacement,
};
use oyna_viewer::{GyroConfig, GyroOutput, GyroSample, PadMapper, RawPad};

uniffi::setup_scaffolding!();

/// Takes a lock, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What went wrong at the boundary.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum ViewerFfiError {
    /// A stored layout could not be parsed. The caller falls back to the
    /// default for its orientation rather than showing the person an error.
    #[error("the layout is not a layout: {message}")]
    BadLayout {
        /// The parser's own message.
        message: String,
    },
}

// ---- Controller mapping (plan 05 M1) ---------------------------------------

/// What the person is holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum PadKindFfi {
    /// An Xbox pad, or anything reporting the Xbox layout.
    Xbox,
    /// A DualSense or DualShock.
    PlayStation,
    /// A Switch Pro or Joy-Con.
    Switch,
    /// Anything else.
    Generic,
    /// The on-screen gamepad.
    Touch,
}

impl From<PadKindFfi> for oyna_protocol::gamepad::PadKind {
    fn from(kind: PadKindFfi) -> Self {
        match kind {
            PadKindFfi::Xbox => Self::Xbox,
            PadKindFfi::PlayStation => Self::PlayStation,
            PadKindFfi::Switch => Self::Switch,
            PadKindFfi::Generic => Self::Generic,
            PadKindFfi::Touch => Self::Touch,
        }
    }
}

/// One raw controller report, as a platform API delivers it.
///
/// Sticks are `-1..=1` with Y up, triggers `0..=1`, and `buttons` is in the
/// pad's own layout — the mapper applies the Nintendo A/B swap, so a platform
/// must not.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct RawPadReport {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// What the person is holding.
    pub kind: PadKindFfi,
    /// The protocol's button bits, in the pad's own layout.
    pub buttons: u32,
    /// Left trigger, `0..=1`.
    pub left_trigger: f32,
    /// Right trigger, `0..=1`.
    pub right_trigger: f32,
    /// Left stick X, `-1..=1`.
    pub left_stick_x: f32,
    /// Left stick Y, `-1..=1`, up positive.
    pub left_stick_y: f32,
    /// Right stick X, `-1..=1`.
    pub right_stick_x: f32,
    /// Right stick Y, `-1..=1`, up positive.
    pub right_stick_y: f32,
}

/// One snapshot, in the shape the wire takes.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct PadSnapshot {
    /// Viewer-local pad index.
    pub pad: u8,
    /// The protocol's button bits, in the Xbox layout.
    pub buttons: u32,
    /// Left trigger, `0..=65535`.
    pub left_trigger: u16,
    /// Right trigger, `0..=65535`.
    pub right_trigger: u16,
    /// Left stick X, `-32768..=32767`.
    pub left_stick_x: i16,
    /// Left stick Y, `-32768..=32767`, up positive.
    pub left_stick_y: i16,
    /// Right stick X, `-32768..=32767`.
    pub right_stick_x: i16,
    /// Right stick Y, `-32768..=32767`, up positive.
    pub right_stick_y: i16,
}

/// Where the gyro's output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum GyroOutputFfi {
    /// The right stick: works in every game.
    RightStick,
    /// Relative mouse motion: only in a game that reads the mouse.
    RelativeMouse,
}

/// How gyro aiming behaves.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct GyroConfigFfi {
    /// Whether gyro aiming is on at all.
    pub enabled: bool,
    /// Degrees per second that deflect the stick fully.
    pub full_scale_dps: f32,
    /// Flip the pitch axis.
    pub invert_y: bool,
    /// Only aim while the modifier is held.
    pub ratchet: bool,
    /// Where the output goes.
    pub output: GyroOutputFfi,
}

impl From<GyroConfigFfi> for GyroConfig {
    fn from(config: GyroConfigFfi) -> Self {
        Self {
            enabled: config.enabled,
            full_scale_dps: config.full_scale_dps,
            invert_y: config.invert_y,
            ratchet: config.ratchet,
            output: match config.output {
                GyroOutputFfi::RightStick => GyroOutput::RightStick,
                GyroOutputFfi::RelativeMouse => GyroOutput::RelativeMouse,
            },
        }
    }
}

/// One gyro reading, in degrees per second.
#[derive(Debug, Clone, Copy, uniffi::Record)]
pub struct GyroSampleFfi {
    /// Pitch rate, nose up positive.
    pub pitch: f32,
    /// Yaw rate, turning right positive.
    pub yaw: f32,
    /// Roll rate; unused by the mapper but kept for calibration.
    pub roll: f32,
}

impl From<GyroSampleFfi> for GyroSample {
    fn from(sample: GyroSampleFfi) -> Self {
        Self {
            pitch: sample.pitch,
            yaw: sample.yaw,
            roll: sample.roll,
        }
    }
}

/// The one controller mapping, shared by every viewer.
///
/// A platform reads its own API's values, fills a [`RawPadReport`] and calls
/// [`PadMapper::map`]. The deadzone, the trigger threshold, the Nintendo A/B
/// swap and the gyro contribution all happen here, so four platforms cannot
/// drift apart; `crates/viewer/tests/gamepad_vectors.json` is the contract.
#[derive(Debug, uniffi::Object)]
pub struct PadMapperHandle {
    inner: Mutex<PadMapper>,
}

#[uniffi::export]
impl PadMapperHandle {
    /// A mapper for one pad.
    #[uniffi::constructor]
    pub fn new(kind: PadKindFfi) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PadMapper::new(kind.into())),
        })
    }

    /// Maps one raw report to the snapshot the wire takes.
    pub fn map(&self, raw: RawPadReport) -> PadSnapshot {
        let pad = RawPad {
            pad: raw.pad,
            kind: raw.kind.into(),
            buttons: raw.buttons,
            left_trigger: raw.left_trigger,
            right_trigger: raw.right_trigger,
            left_stick: (raw.left_stick_x, raw.left_stick_y),
            right_stick: (raw.right_stick_x, raw.right_stick_y),
        };
        let state = lock(&self.inner).map(&pad);
        PadSnapshot {
            pad: state.pad,
            buttons: state.buttons,
            left_trigger: state.left_trigger,
            right_trigger: state.right_trigger,
            left_stick_x: state.left_stick_x,
            left_stick_y: state.left_stick_y,
            right_stick_x: state.right_stick_x,
            right_stick_y: state.right_stick_y,
        }
    }

    /// Turns gyro aiming on or off and sets its shape.
    pub fn set_gyro(&self, config: GyroConfigFfi) {
        lock(&self.inner).set_gyro(config.into());
    }

    /// Records the pad's resting orientation, so a held-still pad does not
    /// drift the camera.
    pub fn calibrate(&self, sample: GyroSampleFfi) {
        lock(&self.inner).calibrate(sample.into());
    }

    /// Feeds one gyro reading. `modifier_held` is the ratchet button.
    pub fn gyro(&self, sample: GyroSampleFfi, modifier_held: bool) {
        lock(&self.inner).gyro(sample.into(), modifier_held);
    }

    /// Takes the relative mouse motion the gyro produced since the last call,
    /// or `None` when there is none. Only meaningful with
    /// [`GyroOutputFfi::RelativeMouse`].
    pub fn take_gyro_mouse(&self) -> Option<GyroMouse> {
        let (dx, dy) = lock(&self.inner).take_gyro_mouse();
        (dx != 0 || dy != 0).then_some(GyroMouse { dx, dy })
    }
}

/// Relative mouse motion the gyro produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct GyroMouse {
    /// Counts right.
    pub dx: i16,
    /// Counts down.
    pub dy: i16,
}

// ---- On-screen gamepad layout (plan 06 M1) --------------------------------

/// Which way the device is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum OrientationFfi {
    /// Wider than tall.
    Landscape,
    /// Taller than wide.
    Portrait,
}

impl From<OrientationFfi> for Orientation {
    fn from(orientation: OrientationFfi) -> Self {
        match orientation {
            OrientationFfi::Landscape => Self::Landscape,
            OrientationFfi::Portrait => Self::Portrait,
        }
    }
}

impl From<Orientation> for OrientationFfi {
    fn from(orientation: Orientation) -> Self {
        match orientation {
            Orientation::Landscape => Self::Landscape,
            Orientation::Portrait => Self::Portrait,
        }
    }
}

/// One control on the overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum TouchControlFfi {
    /// The left stick.
    LeftStick,
    /// The right stick.
    RightStick,
    /// The look area: drag to aim.
    LookArea,
    /// The D-pad.
    Dpad,
    /// The A button.
    A,
    /// The B button.
    B,
    /// The X button.
    X,
    /// The Y button.
    Y,
    /// The left bumper.
    LeftBumper,
    /// The right bumper.
    RightBumper,
    /// The left trigger.
    LeftTrigger,
    /// The right trigger.
    RightTrigger,
    /// View.
    View,
    /// Menu.
    Menu,
    /// Guide.
    Guide,
}

impl From<TouchControlFfi> for TouchControl {
    fn from(control: TouchControlFfi) -> Self {
        match control {
            TouchControlFfi::LeftStick => Self::LeftStick,
            TouchControlFfi::RightStick => Self::RightStick,
            TouchControlFfi::LookArea => Self::LookArea,
            TouchControlFfi::Dpad => Self::Dpad,
            TouchControlFfi::A => Self::A,
            TouchControlFfi::B => Self::B,
            TouchControlFfi::X => Self::X,
            TouchControlFfi::Y => Self::Y,
            TouchControlFfi::LeftBumper => Self::LeftBumper,
            TouchControlFfi::RightBumper => Self::RightBumper,
            TouchControlFfi::LeftTrigger => Self::LeftTrigger,
            TouchControlFfi::RightTrigger => Self::RightTrigger,
            TouchControlFfi::View => Self::View,
            TouchControlFfi::Menu => Self::Menu,
            TouchControlFfi::Guide => Self::Guide,
        }
    }
}

impl From<TouchControl> for TouchControlFfi {
    fn from(control: TouchControl) -> Self {
        match control {
            TouchControl::LeftStick => Self::LeftStick,
            TouchControl::RightStick => Self::RightStick,
            TouchControl::LookArea => Self::LookArea,
            TouchControl::Dpad => Self::Dpad,
            TouchControl::A => Self::A,
            TouchControl::B => Self::B,
            TouchControl::X => Self::X,
            TouchControl::Y => Self::Y,
            TouchControl::LeftBumper => Self::LeftBumper,
            TouchControl::RightBumper => Self::RightBumper,
            TouchControl::LeftTrigger => Self::LeftTrigger,
            TouchControl::RightTrigger => Self::RightTrigger,
            TouchControl::View => Self::View,
            TouchControl::Menu => Self::Menu,
            TouchControl::Guide => Self::Guide,
        }
    }
}

/// How the left stick behaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LeftStickModeFfi {
    /// The stick stays where it is drawn.
    Fixed,
    /// The stick appears where the thumb lands.
    Floating,
}

/// What the right half of the screen does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RightSideModeFfi {
    /// A right stick.
    RightStick,
    /// Relative mouse motion, for a mouse-look game.
    RelativeMouse,
}

/// One control's place on the overlay.
///
/// `x` and `y` are the centre, `width` and `height` the size, all as fractions
/// of the safe area.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct TouchPlacementFfi {
    /// Centre across, `0.0` left to `1.0` right.
    pub x: f32,
    /// Centre down, `0.0` top to `1.0` bottom.
    pub y: f32,
    /// Width as a fraction of the safe area.
    pub width: f32,
    /// Height as a fraction of the safe area.
    pub height: f32,
    /// Scale in percent, 50..=200.
    pub scale_percent: u16,
    /// Opacity in percent, 20..=80.
    pub opacity_percent: u8,
    /// Whether the person hid it.
    pub visible: bool,
}

impl From<TouchPlacement> for TouchPlacementFfi {
    fn from(placement: TouchPlacement) -> Self {
        Self {
            x: placement.x,
            y: placement.y,
            width: placement.width,
            height: placement.height,
            scale_percent: placement.scale_percent,
            opacity_percent: placement.opacity_percent,
            visible: placement.visible,
        }
    }
}

impl From<TouchPlacementFfi> for TouchPlacement {
    fn from(placement: TouchPlacementFfi) -> Self {
        let mut value = Self {
            x: placement.x,
            y: placement.y,
            width: placement.width,
            height: placement.height,
            scale_percent: placement.scale_percent,
            opacity_percent: placement.opacity_percent,
            visible: placement.visible,
        };
        value.normalise();
        value
    }
}

/// One control and where it sits.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct TouchEntryFfi {
    /// Which control.
    pub control: TouchControlFfi,
    /// Where it sits.
    pub placement: TouchPlacementFfi,
}

/// The on-screen gamepad layout.
///
/// The schema, the defaults and the validation live in `crates/viewer`; this
/// carries them across the FFI so the Android and iOS overlays draw the same
/// thing and an edited layout moves between them.
#[derive(Debug, uniffi::Object)]
pub struct TouchLayoutHandle {
    inner: Mutex<TouchLayout>,
}

#[uniffi::export]
impl TouchLayoutHandle {
    /// The default layout for an orientation.
    #[uniffi::constructor]
    pub fn default_for(orientation: OrientationFfi) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(TouchLayout::default_for(orientation.into())),
        })
    }

    /// Reads a layout from app storage, repairing it.
    ///
    /// A layout this build cannot parse at all is not an error the person
    /// should see: the caller falls back to [`Self::default_for`].
    #[uniffi::constructor]
    pub fn from_json(text: String) -> Result<Arc<Self>, ViewerFfiError> {
        let layout = TouchLayout::from_json(&text).map_err(|error| ViewerFfiError::BadLayout {
            message: error.to_string(),
        })?;
        Ok(Arc::new(Self {
            inner: Mutex::new(layout),
        }))
    }

    /// The layout as JSON, for app storage.
    pub fn to_json(&self) -> String {
        lock(&self.inner).to_json().unwrap_or_default()
    }

    /// Clamps every placement into range and fills in a missing control.
    ///
    /// Returns whether anything changed, so a caller can write the repaired
    /// layout back once instead of on every load.
    pub fn normalise(&self) -> bool {
        lock(&self.inner).normalise()
    }

    /// Which way the device is held.
    pub fn orientation(&self) -> OrientationFfi {
        lock(&self.inner).orientation.into()
    }

    /// How the left stick behaves.
    pub fn left_stick(&self) -> LeftStickModeFfi {
        match lock(&self.inner).left_stick {
            LeftStickMode::Fixed => LeftStickModeFfi::Fixed,
            LeftStickMode::Floating => LeftStickModeFfi::Floating,
        }
    }

    /// What the right half does.
    pub fn right_side(&self) -> RightSideModeFfi {
        match lock(&self.inner).right_side {
            RightSideMode::RightStick => RightSideModeFfi::RightStick,
            RightSideMode::RelativeMouse => RightSideModeFfi::RelativeMouse,
        }
    }

    /// Every control, in draw order.
    pub fn entries(&self) -> Vec<TouchEntryFfi> {
        lock(&self.inner)
            .entries
            .iter()
            .map(|entry: &TouchEntry| TouchEntryFfi {
                control: entry.control.into(),
                placement: entry.placement.into(),
            })
            .collect()
    }

    /// Where one control sits, or `None` when this build does not know it.
    pub fn placement(&self, control: TouchControlFfi) -> Option<TouchPlacementFfi> {
        lock(&self.inner)
            .placement(control.into())
            .copied()
            .map(Into::into)
    }

    /// Moves or resizes one control, clamped into range.
    pub fn set_placement(&self, control: TouchControlFfi, placement: TouchPlacementFfi) {
        if let Some(target) = lock(&self.inner).placement_mut(control.into()) {
            *target = placement.into();
        }
    }
}

// ---- Desk/Game rule table (plan 02 M1) ------------------------------------

/// The session-wide mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum SessionModeFfi {
    /// Ordinary desktop streaming.
    Desk,
    /// Game mode: latency-first settings, relative input, pads.
    Game,
}

impl From<SessionMode> for SessionModeFfi {
    fn from(mode: SessionMode) -> Self {
        match mode {
            SessionMode::Desk => Self::Desk,
            SessionMode::Game => Self::Game,
        }
    }
}

impl From<SessionModeFfi> for SessionMode {
    fn from(mode: SessionModeFfi) -> Self {
        match mode {
            SessionModeFfi::Desk => Self::Desk,
            SessionModeFfi::Game => Self::Game,
        }
    }
}

/// Why the mode is what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ModeSourceFfi {
    /// A person chose it; this pins the mode.
    Manual,
    /// The viewer's first pad attached, or its last one went away.
    ControllerConnected,
    /// A full-screen game is in front on the host.
    HostFullscreen,
    /// The ten-second rule decided, with no source present.
    Auto,
}

impl From<ModeSourceFfi> for ModeSource {
    fn from(source: ModeSourceFfi) -> Self {
        match source {
            ModeSourceFfi::Manual => Self::Manual,
            ModeSourceFfi::ControllerConnected => Self::ControllerConnected,
            ModeSourceFfi::HostFullscreen => Self::HostFullscreen,
            ModeSourceFfi::Auto => Self::Auto,
        }
    }
}

/// The shared Desk/Game rule table.
///
/// The host and the viewer each keep one and feed it the same events, so they
/// cannot disagree about what the mode should be. Every method returns the mode
/// to confirm when it changed, and `None` when nothing moved.
#[derive(Debug, uniffi::Object)]
pub struct ModePolicyHandle {
    inner: Mutex<ModePolicy>,
}

#[uniffi::export]
impl ModePolicyHandle {
    /// A fresh policy: desk mode, no pin, no automatic source.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ModePolicy::new()),
        })
    }

    /// Feeds one event. Returns the mode to confirm when it changed.
    pub fn apply(
        &self,
        mode: SessionModeFfi,
        source: ModeSourceFfi,
        now_ms: u64,
    ) -> Option<SessionModeFfi> {
        lock(&self.inner)
            .apply(mode.into(), source.into(), now_ms)
            .map(Into::into)
    }

    /// Runs the ten-second rule. Returns the mode to confirm when it changed.
    pub fn tick(&self, now_ms: u64) -> Option<SessionModeFfi> {
        lock(&self.inner).tick(now_ms).map(Into::into)
    }

    /// Hands the mode back to the automatic sources.
    pub fn clear_pin(&self, now_ms: u64) -> Option<SessionModeFfi> {
        lock(&self.inner).clear_pin(now_ms).map(Into::into)
    }

    /// The mode the policy currently holds.
    pub fn mode(&self) -> SessionModeFfi {
        lock(&self.inner).mode().into()
    }

    /// Whether a person pinned the mode.
    pub fn pinned(&self) -> bool {
        lock(&self.inner).pinned()
    }

    /// Whether the viewer has at least one pad attached.
    pub fn controller_connected(&self) -> bool {
        lock(&self.inner).controller_connected()
    }

    /// Whether a full-screen game is in front on the host.
    pub fn host_fullscreen(&self) -> bool {
        lock(&self.inner).host_fullscreen()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_mapper_applies_the_nintendo_swap() {
        // The one rule a platform must not implement itself: a Switch pad's
        // physical A is the protocol's B.
        let mapper = PadMapperHandle::new(PadKindFfi::Switch);
        let raw = RawPadReport {
            pad: 0,
            kind: PadKindFfi::Switch,
            buttons: oyna_protocol::gamepad::PAD_A,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick_x: 0.0,
            left_stick_y: 0.0,
            right_stick_x: 0.0,
            right_stick_y: 0.0,
        };
        let snapshot = mapper.map(raw);
        assert_eq!(snapshot.buttons, oyna_protocol::gamepad::PAD_B);
    }

    #[test]
    fn a_stick_inside_the_deadzone_reads_as_centred() {
        let mapper = PadMapperHandle::new(PadKindFfi::Xbox);
        let raw = RawPadReport {
            pad: 0,
            kind: PadKindFfi::Xbox,
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick_x: 0.02,
            left_stick_y: 0.02,
            right_stick_x: 0.0,
            right_stick_y: 0.0,
        };
        let snapshot = mapper.map(raw);
        assert_eq!(snapshot.left_stick_x, 0);
        assert_eq!(snapshot.left_stick_y, 0);
    }

    #[test]
    fn a_full_deflection_reaches_the_ends() {
        let mapper = PadMapperHandle::new(PadKindFfi::Xbox);
        let raw = RawPadReport {
            pad: 0,
            kind: PadKindFfi::Xbox,
            buttons: 0,
            left_trigger: 1.0,
            right_trigger: 0.0,
            left_stick_x: 1.0,
            left_stick_y: 0.0,
            right_stick_x: 0.0,
            right_stick_y: -1.0,
        };
        let snapshot = mapper.map(raw);
        assert_eq!(snapshot.left_trigger, u16::MAX);
        assert_eq!(snapshot.left_stick_x, i16::MAX);
        // Symmetric, not `i16::MIN`: the mapper scales by 32767 in both
        // directions so a stick pushed fully left and one pushed fully right
        // travel the same distance.
        assert_eq!(snapshot.right_stick_y, -i16::MAX);
    }

    #[test]
    fn a_diagonal_stick_is_clamped_radially_not_per_axis() {
        // A stick pushed into a corner reports (1, -1), whose magnitude is
        // sqrt(2). Clamping each axis separately would let a corner reach
        // further than an edge, which is the classic "faster on the diagonal"
        // bug; the mapper scales the vector instead.
        let mapper = PadMapperHandle::new(PadKindFfi::Xbox);
        let raw = RawPadReport {
            pad: 0,
            kind: PadKindFfi::Xbox,
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick_x: 1.0,
            left_stick_y: -1.0,
            right_stick_x: 0.0,
            right_stick_y: 0.0,
        };
        let snapshot = mapper.map(raw);
        let magnitude = f64::from(snapshot.left_stick_x).hypot(f64::from(snapshot.left_stick_y));
        assert!(
            magnitude <= 32_767.0 + 1.0,
            "a corner must not exceed full deflection: {magnitude}"
        );
        assert!(
            magnitude > 32_000.0,
            "a corner must still be nearly full: {magnitude}"
        );
    }

    #[test]
    fn the_default_layout_round_trips_through_json() {
        let layout = TouchLayoutHandle::default_for(OrientationFfi::Landscape);
        let json = layout.to_json();
        let back = TouchLayoutHandle::from_json(json).expect("parse");
        assert_eq!(back.entries(), layout.entries());
        assert_eq!(back.orientation(), OrientationFfi::Landscape);
    }

    #[test]
    fn a_layout_that_is_not_a_layout_is_an_error() {
        assert!(TouchLayoutHandle::from_json("not json".to_owned()).is_err());
    }

    #[test]
    fn a_placement_is_clamped_into_the_safe_area() {
        let layout = TouchLayoutHandle::default_for(OrientationFfi::Portrait);
        layout.set_placement(
            TouchControlFfi::A,
            TouchPlacementFfi {
                x: 5.0,
                y: -5.0,
                width: 0.1,
                height: 0.1,
                scale_percent: 9_000,
                opacity_percent: 0,
                visible: true,
            },
        );
        let placement = layout.placement(TouchControlFfi::A).expect("A");
        assert!(placement.x <= 1.0 && placement.x >= 0.0);
        assert!(placement.y <= 1.0 && placement.y >= 0.0);
        assert_eq!(placement.scale_percent, 200);
        assert_eq!(placement.opacity_percent, 20);
    }

    #[test]
    fn a_pad_enters_game_mode_and_a_person_can_pin_desk() {
        let policy = ModePolicyHandle::new();
        assert_eq!(policy.mode(), SessionModeFfi::Desk);

        let changed = policy.apply(
            SessionModeFfi::Game,
            ModeSourceFfi::ControllerConnected,
            1_000,
        );
        assert_eq!(changed, Some(SessionModeFfi::Game));
        assert_eq!(policy.mode(), SessionModeFfi::Game);
        assert!(!policy.pinned());

        // A person pins desk; the pad is still attached but no longer decides.
        assert_eq!(
            policy.apply(SessionModeFfi::Desk, ModeSourceFfi::Manual, 2_000),
            Some(SessionModeFfi::Desk)
        );
        assert!(policy.pinned());
        assert_eq!(
            policy.apply(
                SessionModeFfi::Game,
                ModeSourceFfi::ControllerConnected,
                3_000
            ),
            None
        );
        assert_eq!(policy.mode(), SessionModeFfi::Desk);
    }

    #[test]
    fn the_ten_second_rule_leaves_game_mode() {
        let policy = ModePolicyHandle::new();
        policy.apply(
            SessionModeFfi::Game,
            ModeSourceFfi::ControllerConnected,
            1_000,
        );
        // The pad goes away; the mode holds until both sources have been gone
        // for ten seconds.
        policy.apply(
            SessionModeFfi::Desk,
            ModeSourceFfi::ControllerConnected,
            2_000,
        );
        assert_eq!(policy.mode(), SessionModeFfi::Game);
        assert_eq!(policy.tick(11_000), None);
        assert_eq!(policy.tick(12_001), Some(SessionModeFfi::Desk));
    }
}
