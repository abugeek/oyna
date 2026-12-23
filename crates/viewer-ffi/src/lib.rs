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

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use oyna_protocol::GamepadEvent;
use oyna_protocol::gamepad::{PadAttach, PadDetach, Rumble};
use oyna_protocol::mode::{ModePolicy, ModeSource, SessionMode};
use oyna_viewer::touch_pad::{
    LeftStickMode, Orientation, RightSideMode, TouchControl, TouchEntry, TouchLayout,
    TouchPlacement,
};
use oyna_viewer::{
    AudioTarget, DecodeBudget, DecodeCodec, GyroConfig, GyroOutput, GyroSample, PadMapper,
    PadScheduler, RawPad, RumbleIn, truncate_pad_name,
};

uniffi::setup_scaffolding!();

pub mod link;
pub mod phone_files;
#[cfg(unix)]
pub mod phone_receive;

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
    /// A stored decode budget could not be parsed. The caller falls back to an
    /// empty budget, which allows everything until the next warm-up.
    #[error("the decode budget is not a budget: {message}")]
    BadBudget {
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

    /// Moves one control's centre, which is what the editor's drag does.
    ///
    /// Returns whether the control is in this layout.
    pub fn move_control(&self, control: TouchControlFfi, x: f32, y: f32) -> bool {
        lock(&self.inner).move_control(control.into(), x, y)
    }

    /// Resizes one control, which is what the editor's pinch does.
    ///
    /// Returns whether the control is in this layout.
    pub fn resize_control(&self, control: TouchControlFfi, percent: u16) -> bool {
        lock(&self.inner).resize_control(control.into(), percent)
    }

    /// Shows or hides one control, which is what the editor's eye does.
    ///
    /// Returns whether the control is in this layout.
    pub fn set_visible(&self, control: TouchControlFfi, visible: bool) -> bool {
        lock(&self.inner).set_visible(control.into(), visible)
    }

    /// Puts every control back where the defaults put it.
    ///
    /// The orientation and the two mode choices are kept: a person who resets
    /// the arrangement has not asked to be turned back to a right stick.
    pub fn reset(&self) {
        lock(&self.inner).reset();
    }

    /// Sets every control's scale, which is the larger-controls preset.
    ///
    /// One number rather than a second layout: a person who needs bigger targets
    /// should not lose the layout they arranged.
    pub fn set_scale(&self, percent: u16) {
        lock(&self.inner).set_scale(percent);
    }

    /// Sets how the left stick behaves.
    pub fn set_left_stick(&self, mode: LeftStickModeFfi) {
        lock(&self.inner).left_stick = match mode {
            LeftStickModeFfi::Fixed => LeftStickMode::Fixed,
            LeftStickModeFfi::Floating => LeftStickMode::Floating,
        };
    }

    /// Sets what the right half does.
    ///
    /// A right stick suits a game that reads one; relative mouse suits a
    /// mouse-look game, where a stick would be a second, worse pointer.
    pub fn set_right_side(&self, mode: RightSideModeFfi) {
        lock(&self.inner).right_side = match mode {
            RightSideModeFfi::RightStick => RightSideMode::RightStick,
            RightSideModeFfi::RelativeMouse => RightSideMode::RelativeMouse,
        };
    }
}

// ---- Decoder warm-up (plan 08 M6) -----------------------------------------

/// A codec, as the platform names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DecodeCodecFfi {
    /// H.264.
    H264,
    /// HEVC.
    Hevc,
    /// AV1.
    Av1,
}

impl From<DecodeCodecFfi> for DecodeCodec {
    fn from(codec: DecodeCodecFfi) -> Self {
        match codec {
            DecodeCodecFfi::H264 => Self::H264,
            DecodeCodecFfi::Hevc => Self::Hevc,
            DecodeCodecFfi::Av1 => Self::Av1,
        }
    }
}

/// What this device's decoders were measured at.
///
/// A decoder's advertised frame rate is a capability range, not a measurement.
/// The viewer measures it once at session start and remembers the result per
/// codec and size, so the policy never asks for frames the decoder cannot keep
/// up with.
#[derive(uniffi::Object)]
pub struct DecodeBudgetHandle {
    inner: Mutex<DecodeBudget>,
}

impl std::fmt::Debug for DecodeBudgetHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeBudgetHandle")
            .field("budget", &*lock(&self.inner))
            .finish()
    }
}

#[uniffi::export]
impl DecodeBudgetHandle {
    /// An empty budget: nothing measured yet, so everything is allowed.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(DecodeBudget::new()),
        })
    }

    /// Reads a budget from app storage.
    ///
    /// A budget this build cannot parse is not an error the person should see:
    /// the caller falls back to [`Self::new`], which allows everything until the
    /// next warm-up.
    #[uniffi::constructor]
    pub fn from_json(text: String) -> Result<Arc<Self>, ViewerFfiError> {
        let budget = DecodeBudget::from_json(&text).map_err(|error| ViewerFfiError::BadBudget {
            message: error.to_string(),
        })?;
        Ok(Arc::new(Self {
            inner: Mutex::new(budget),
        }))
    }

    /// The budget as JSON, for app storage.
    pub fn to_json(&self) -> String {
        lock(&self.inner).to_json().unwrap_or_default()
    }

    /// Records a measurement, replacing any earlier one for the same codec and
    /// size.
    pub fn record(&self, codec: DecodeCodecFfi, width: u32, height: u32, fps_max: u32) {
        lock(&self.inner).record(codec.into(), width, height, fps_max);
    }

    /// What this decoder was measured at, or `None` when it has not been.
    pub fn fps_max(&self, codec: DecodeCodecFfi, width: u32, height: u32) -> Option<u32> {
        lock(&self.inner).fps_max(codec.into(), width, height)
    }

    /// The highest rate this decoder can be asked for, or `None` when it has
    /// not been measured.
    pub fn ceiling(&self, codec: DecodeCodecFfi, width: u32, height: u32) -> Option<u32> {
        lock(&self.inner).ceiling(codec.into(), width, height)
    }

    /// Whether this decoder can be asked for `fps` at this size.
    ///
    /// An unmeasured decoder is allowed: a device we have not measured must not
    /// be blocked from streaming at all.
    pub fn allows(&self, codec: DecodeCodecFfi, width: u32, height: u32, fps: u32) -> bool {
        lock(&self.inner).allows(codec.into(), width, height, fps)
    }
}

/// The rate a warm-up measured, or `None` when it did not measure one.
///
/// A warm-up that saw too few frames measured the setup cost, and one that took
/// no time measured nothing at all.
#[uniffi::export]
pub fn decode_warm_up_fps(frames: u32, elapsed_ms: u64) -> Option<u32> {
    DecodeBudget::warm_up_fps(frames, elapsed_ms)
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

/// The audio playout target a viewer holds, per session mode (plan 12 M2).
///
/// In game mode a gunshot and its muzzle flash have to feel simultaneous, so
/// the target is two frame durations plus the jitter the viewer measured,
/// floored at 15 ms and capped at 40 ms. Desk mode keeps the target it was
/// built with. The rule is here so all four viewers cannot drift apart.
#[derive(uniffi::Object)]
pub struct AudioTargetHandle {
    inner: Mutex<AudioTarget>,
}

impl std::fmt::Debug for AudioTargetHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioTargetHandle")
            .field("target", &*lock(&self.inner))
            .finish()
    }
}

#[uniffi::export]
impl AudioTargetHandle {
    /// A target that keeps `desk_ms` in desk mode.
    #[uniffi::constructor]
    pub fn new(desk_ms: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(AudioTarget::new(desk_ms)),
        })
    }

    /// Records one packet's arrival excess, in microseconds.
    pub fn observe(&self, excess_us: u32) {
        lock(&self.inner).observe(excess_us);
    }

    /// The frame duration the host is sending, in microseconds.
    ///
    /// The host puts this on the wire per packet, so the viewer learns it
    /// rather than assuming 20 ms: game mode sends 10 ms frames.
    pub fn set_frame_duration_us(&self, us: u32) {
        lock(&self.inner).set_frame_duration_us(us);
    }

    /// The frame duration in use, in microseconds.
    pub fn frame_duration_us(&self) -> u32 {
        lock(&self.inner).frame_duration_us()
    }

    /// The measured jitter p95, in microseconds.
    pub fn jitter_p95_us(&self) -> u32 {
        lock(&self.inner).jitter_p95_us()
    }

    /// The target to hold in `mode`, in milliseconds.
    pub fn target_ms(&self, mode: SessionModeFfi) -> u32 {
        lock(&self.inner).target_ms(mode.into())
    }

    /// Forgets the measurements, keeping the desk target and frame duration.
    pub fn reset(&self) {
        lock(&self.inner).reset();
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

// ---- The pads a viewer holds (plan 05 M2) ---------------------------------

/// One motor pair to drive, or to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct RumbleLevel {
    /// Viewer-local pad index.
    pub pad: u8,
    /// Low-frequency (large) motor, `0..=65535`.
    pub low: u16,
    /// High-frequency (small) motor, `0..=65535`.
    pub high: u16,
}

/// The pads this viewer holds, and the packets to send for them.
///
/// A platform reads its own controller API, fills a [`RawPadReport`] and calls
/// [`PadSessionHandle::update`]. This decides *when* a snapshot goes out — on a
/// change, and every 50 ms so a lost release heals — and hands back the bytes
/// to send. The alternative is each platform reimplementing the keep-alive,
/// which is the fourth copy of a rule that already exists once.
///
/// Time is the caller's: every method that needs a clock takes `now_ms` from a
/// monotonic source the platform already has, so the same handle is testable
/// without sleeping.
#[derive(Debug, uniffi::Object)]
pub struct PadSessionHandle {
    inner: Mutex<PadSession>,
}

#[derive(Debug)]
struct PadSession {
    /// When the caller's clock read zero.
    origin: Instant,
    pads: PadScheduler,
    mappers: BTreeMap<u8, PadMapper>,
    rumble: RumbleIn,
}

impl PadSession {
    /// Turns the caller's monotonic milliseconds into an instant.
    fn at(&self, now_ms: u64) -> Instant {
        self.origin + Duration::from_millis(now_ms)
    }
}

#[uniffi::export]
impl PadSessionHandle {
    /// A session holding no pads.
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(PadSession {
                origin: Instant::now(),
                pads: PadScheduler::new(),
                mappers: BTreeMap::new(),
                rumble: RumbleIn::new(),
            }),
        })
    }

    /// Records a pad the person is holding, and returns the `PAD_ATTACH` frame
    /// to send.
    ///
    /// `None` for an index at or above the viewer's limit and for a pad that is
    /// already attached: the caller then sends nothing, because the host would
    /// see a second attach for a pad it already knows.
    pub fn attach(&self, pad: u8, kind: PadKindFfi, name: String) -> Option<Vec<u8>> {
        let mut session = lock(&self.inner);
        let name = truncate_pad_name(&name);
        if !session.pads.attach(pad, kind.into(), &name) {
            return None;
        }
        session.mappers.insert(pad, PadMapper::new(kind.into()));
        match (PadAttach {
            pad,
            kind: kind.into(),
            name,
        })
        .packet()
        {
            Ok(packet) => Some(packet),
            Err(error) => {
                // The name is cosmetic; a pad that cannot be announced is not
                // attached at all, so the caller is not told it worked.
                tracing::warn!(?error, pad, "pad name refused");
                session.pads.detach(pad);
                session.mappers.remove(&pad);
                None
            }
        }
    }

    /// Forgets a pad, and returns the `PAD_DETACH` frame to send.
    ///
    /// `None` when the pad was not attached, so a duplicate detach sends
    /// nothing.
    pub fn detach(&self, pad: u8) -> Option<Vec<u8>> {
        let mut session = lock(&self.inner);
        if !session.pads.detach(pad) {
            return None;
        }
        session.mappers.remove(&pad);
        session.rumble.stop(pad);
        Some(PadDetach { pad }.packet())
    }

    /// Applies one raw report through the shared mapping.
    ///
    /// Returns `false` when the pad is not attached, which is a caller bug: the
    /// report is dropped rather than sent for a pad the host never heard of.
    pub fn update(&self, raw: RawPadReport) -> bool {
        let mut session = lock(&self.inner);
        let Some(mapper) = session.mappers.get(&raw.pad) else {
            return false;
        };
        let state = mapper.map(&RawPad {
            pad: raw.pad,
            kind: raw.kind.into(),
            buttons: raw.buttons,
            left_trigger: raw.left_trigger,
            right_trigger: raw.right_trigger,
            left_stick: (raw.left_stick_x, raw.left_stick_y),
            right_stick: (raw.right_stick_x, raw.right_stick_y),
        });
        session.pads.update(state)
    }

    /// The snapshot frames due at `now_ms`, in pad order.
    ///
    /// Empty most of the time: a snapshot goes out when the pad changed and
    /// then every 50 ms, so a caller may call this as often as it likes.
    ///
    /// These are the legacy `gamepad` frames, which carry 8-bit triggers and
    /// drop the Guide, Share and paddle bits. That is the TCP path; a viewer
    /// with a UDP input stream sends the 17-byte snapshot instead, and this
    /// handle does not own that stream's sequence counter.
    pub fn due(&self, now_ms: u64) -> Vec<Vec<u8>> {
        let mut session = lock(&self.inner);
        let now = session.at(now_ms);
        session
            .pads
            .due(now)
            .into_iter()
            .map(|state| {
                oyna_protocol::gamepad_packet(&GamepadEvent {
                    id: state.pad,
                    buttons: u16::try_from(state.buttons & 0xFFFF).unwrap_or(u16::MAX),
                    // 0..=65535 back to 0..=255, the inverse of the host's
                    // `* 257`.
                    left_trigger: u8::try_from(state.left_trigger / 257).unwrap_or(u8::MAX),
                    right_trigger: u8::try_from(state.right_trigger / 257).unwrap_or(u8::MAX),
                    left_stick_x: state.left_stick_x,
                    left_stick_y: state.left_stick_y,
                    right_stick_x: state.right_stick_x,
                    right_stick_y: state.right_stick_y,
                })
            })
            .collect()
    }

    /// How many pads are attached.
    ///
    /// The first one entering and the last one leaving are what drive the
    /// `ControllerConnected` mode source (plan 02 M4).
    pub fn count(&self) -> u8 {
        u8::try_from(lock(&self.inner).pads.count()).unwrap_or(u8::MAX)
    }

    /// Applies one rumble command from the host.
    ///
    /// Returns the level to drive when it changed, and `None` for a repeat of
    /// the level already running (the ttl is still extended) and for a stop of
    /// a pad that was not buzzing.
    pub fn rumble(
        &self,
        pad: u8,
        low: u16,
        high: u16,
        ttl_ms: u16,
        now_ms: u64,
    ) -> Option<RumbleLevel> {
        let mut session = lock(&self.inner);
        let now = session.at(now_ms);
        session
            .rumble
            .apply(
                Rumble {
                    pad,
                    low,
                    high,
                    ttl_ms,
                },
                now,
            )
            .map(|(pad, low, high)| RumbleLevel { pad, low, high })
    }

    /// Stops every motor whose ttl has passed, so a lost "stop" ends within
    /// the ttl instead of buzzing until the next one arrives.
    pub fn expire_rumble(&self, now_ms: u64) -> Vec<RumbleLevel> {
        let mut session = lock(&self.inner);
        let now = session.at(now_ms);
        session
            .rumble
            .expire(now)
            .into_iter()
            .map(|(pad, low, high)| RumbleLevel { pad, low, high })
            .collect()
    }

    /// Stops one pad's motors. Returns the stop to drive, if it was buzzing.
    pub fn stop_rumble(&self, pad: u8) -> Option<RumbleLevel> {
        lock(&self.inner)
            .rumble
            .stop(pad)
            .map(|(pad, low, high)| RumbleLevel { pad, low, high })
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
    fn the_editor_moves_resizes_hides_and_resets_through_the_ffi() {
        let layout = TouchLayoutHandle::default_for(OrientationFfi::Landscape);
        assert!(layout.move_control(TouchControlFfi::A, 0.5, 0.5));
        let moved = layout.placement(TouchControlFfi::A).expect("A");
        assert!((moved.x - 0.5).abs() < 1e-6);
        assert!(layout.resize_control(TouchControlFfi::A, 175));
        assert_eq!(
            layout
                .placement(TouchControlFfi::A)
                .expect("A")
                .scale_percent,
            175
        );
        assert!(layout.set_visible(TouchControlFfi::B, false));
        assert!(!layout.placement(TouchControlFfi::B).expect("B").visible);
        layout.reset();
        let defaults = TouchLayoutHandle::default_for(OrientationFfi::Landscape);
        assert_eq!(layout.entries(), defaults.entries());
    }

    #[test]
    fn the_decode_budget_records_and_answers_through_the_ffi() {
        let budget = DecodeBudgetHandle::new();
        // Unmeasured: everything is allowed, so a new device can stream.
        assert!(budget.allows(DecodeCodecFfi::Hevc, 1920, 1080, 240));
        assert_eq!(budget.fps_max(DecodeCodecFfi::Hevc, 1920, 1080), None);
        budget.record(DecodeCodecFfi::Hevc, 1920, 1080, 120);
        assert_eq!(budget.fps_max(DecodeCodecFfi::Hevc, 1920, 1080), Some(120));
        assert_eq!(budget.ceiling(DecodeCodecFfi::Hevc, 1920, 1080), Some(108));
        assert!(!budget.allows(DecodeCodecFfi::Hevc, 1920, 1080, 120));
        assert!(budget.allows(DecodeCodecFfi::Hevc, 1920, 1080, 60));
        // And it survives storage.
        let stored = budget.to_json();
        let read = DecodeBudgetHandle::from_json(stored).expect("parse");
        assert_eq!(read.fps_max(DecodeCodecFfi::Hevc, 1920, 1080), Some(120));
    }

    #[test]
    fn a_budget_that_is_not_a_budget_is_an_error_through_the_ffi() {
        assert!(DecodeBudgetHandle::from_json("not json".to_owned()).is_err());
    }

    #[test]
    fn a_warm_up_is_measured_through_the_ffi() {
        assert_eq!(decode_warm_up_fps(120, 1_000), Some(120));
        assert_eq!(decode_warm_up_fps(3, 1_000), None);
        assert_eq!(decode_warm_up_fps(120, 0), None);
    }

    #[test]
    fn the_audio_target_follows_the_mode_through_the_ffi() {
        let target = AudioTargetHandle::new(50);
        assert_eq!(target.target_ms(SessionModeFfi::Desk), 50);
        // 10 ms frames and no jitter yet: two frames, above the floor.
        target.set_frame_duration_us(10_000);
        assert_eq!(target.target_ms(SessionModeFfi::Game), 20);

        // A burst of retries raises the p95, and the target with it.
        for _ in 0..20 {
            target.observe(9_000);
        }
        assert_eq!(target.jitter_p95_us(), 9_000);
        assert_eq!(target.target_ms(SessionModeFfi::Game), 29);
        // Desk mode is untouched by the measurement.
        assert_eq!(target.target_ms(SessionModeFfi::Desk), 50);

        target.reset();
        assert_eq!(target.jitter_p95_us(), 0);
        assert_eq!(target.target_ms(SessionModeFfi::Game), 20);
        assert_eq!(target.frame_duration_us(), 10_000);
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
    /// A neutral report for one pad, with the fields a test cares about.
    fn report(pad: u8, kind: PadKindFfi) -> RawPadReport {
        RawPadReport {
            pad,
            kind,
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick_x: 0.0,
            left_stick_y: 0.0,
            right_stick_x: 0.0,
            right_stick_y: 0.0,
        }
    }

    /// The payload of one OYN1 frame, and its type.
    fn frame(bytes: &[u8]) -> (oyna_protocol::header::PacketType, Vec<u8>) {
        let frame = oyna_protocol::header::decode_frame_exact(bytes).expect("frame");
        let kind = frame.header.packet_type().expect("known type");
        (kind, frame.payload.to_vec())
    }

    #[test]
    fn a_pad_attaches_once_and_announces_itself() {
        let session = PadSessionHandle::new();
        let attach = session.attach(
            0,
            PadKindFfi::Xbox,
            String::from("Xbox Wireless Controller"),
        );
        let (kind, payload) = frame(&attach.expect("attach"));
        assert_eq!(kind, oyna_protocol::header::PacketType::PadAttach);
        let decoded = PadAttach::decode(&payload).expect("padAttach");
        assert_eq!(decoded.pad, 0);
        assert_eq!(decoded.name, "Xbox Wireless Controller");
        assert_eq!(session.count(), 1);

        // A second attach for the same index would be a second pad to the host.
        assert!(
            session
                .attach(0, PadKindFfi::Xbox, String::from("again"))
                .is_none()
        );
        assert_eq!(session.count(), 1);
    }

    #[test]
    fn a_pad_name_is_cut_to_the_wire_limit_rather_than_refused() {
        let session = PadSessionHandle::new();
        let long = "DualSense Wireless Controller ".repeat(8);
        let attach = session.attach(0, PadKindFfi::PlayStation, long);
        let (_, payload) = frame(&attach.expect("attach"));
        let decoded = PadAttach::decode(&payload).expect("padAttach");
        assert_eq!(decoded.name.len(), oyna_protocol::gamepad::MAX_PAD_NAME);
    }

    #[test]
    fn a_snapshot_goes_out_on_a_change_and_then_every_fifty_milliseconds() {
        let session = PadSessionHandle::new();
        session.attach(0, PadKindFfi::Xbox, String::from("pad"));
        // Nothing has been reported yet, so the first snapshot is the neutral
        // one and it is due at once.
        assert_eq!(session.due(0).len(), 1);
        // Nothing changed and the keep-alive has not elapsed.
        assert_eq!(session.due(10), Vec::<Vec<u8>>::new());
        // The keep-alive repeats it, so a lost release heals.
        assert_eq!(session.due(50).len(), 1);
        // A change is due after the coalesce window, not immediately.
        let mut pressed = report(0, PadKindFfi::Xbox);
        pressed.buttons = 0x1000;
        assert!(session.update(pressed));
        assert_eq!(session.due(50), Vec::<Vec<u8>>::new());
        assert_eq!(session.due(51).len(), 1);
    }

    #[test]
    fn a_report_for_a_pad_that_is_not_attached_is_dropped() {
        let session = PadSessionHandle::new();
        assert!(!session.update(report(3, PadKindFfi::Xbox)));
        assert_eq!(session.due(0), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn the_legacy_frame_carries_the_mapped_snapshot() {
        let session = PadSessionHandle::new();
        session.attach(1, PadKindFfi::Switch, String::from("Switch Pro Controller"));
        // The pad's own bottom button is B; the mapper swaps it to A.
        let mut raw = report(1, PadKindFfi::Switch);
        raw.buttons = 0x2000;
        raw.left_trigger = 1.0;
        raw.left_stick_x = 1.0;
        assert!(session.update(raw));
        let frames = session.due(0);
        assert_eq!(frames.len(), 1);
        let (kind, payload) = frame(&frames[0]);
        assert_eq!(kind, oyna_protocol::header::PacketType::Gamepad);
        let event = GamepadEvent::decode(&payload).expect("gamepad");
        assert_eq!(event.id, 1);
        assert_eq!(event.buttons, 0x1000);
        // 65535 back to 8 bits.
        assert_eq!(event.left_trigger, 255);
        assert_eq!(event.left_stick_x, 32767);
    }

    #[test]
    fn a_detach_announces_the_pad_and_stops_its_motors() {
        let session = PadSessionHandle::new();
        session.attach(0, PadKindFfi::Xbox, String::from("pad"));
        assert!(session.rumble(0, 40_000, 20_000, 250, 0).is_some());
        let detach = session.detach(0);
        let (kind, payload) = frame(&detach.expect("detach"));
        assert_eq!(kind, oyna_protocol::header::PacketType::PadDetach);
        assert_eq!(PadDetach::decode(&payload).expect("padDetach").pad, 0);
        assert_eq!(session.count(), 0);
        // The motors are gone with the pad, so nothing is left to expire.
        assert_eq!(session.expire_rumble(1_000), Vec::<RumbleLevel>::new());
        // A duplicate detach sends nothing.
        assert!(session.detach(0).is_none());
    }

    #[test]
    fn a_rumble_repeat_does_not_restart_the_motors_and_the_ttl_ends_them() {
        let session = PadSessionHandle::new();
        session.attach(0, PadKindFfi::Xbox, String::from("pad"));
        assert_eq!(
            session.rumble(0, 40_000, 20_000, 250, 0),
            Some(RumbleLevel {
                pad: 0,
                low: 40_000,
                high: 20_000
            })
        );
        // The host repeats the same level every 100 ms; the motors are already
        // there, so nothing is driven again.
        assert!(session.rumble(0, 40_000, 20_000, 250, 100).is_none());
        // The ttl has not passed.
        assert_eq!(session.expire_rumble(300), Vec::<RumbleLevel>::new());
        // The host stopped repeating, so the motors stop on their own.
        assert_eq!(
            session.expire_rumble(351),
            vec![RumbleLevel {
                pad: 0,
                low: 0,
                high: 0
            }]
        );
        assert_eq!(session.expire_rumble(400), Vec::<RumbleLevel>::new());
    }
}
