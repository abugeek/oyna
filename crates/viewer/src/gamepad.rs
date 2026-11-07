//! Viewer-side game input: when a pad snapshot goes out, and when a rumble
//! command stops (Phase 3 plan 03 M3).
//!
//! Two pieces of policy live here, both pure state so they are unit-tested
//! without a socket or a real clock:
//!
//! - [`PadScheduler`] decides *when* a snapshot is sent. A change goes out
//!   within [`PAD_COALESCE`], an unchanged state is repeated every
//!   [`PAD_KEEPALIVE`] so a lost release heals, and a 1 kHz controller costs at
//!   most one snapshot per millisecond. The wire itself (sequencing, redundancy,
//!   the TCP mirror) belongs to [`crate::input_udp`].
//! - [`RumbleIn`] holds the motors the host asked for and the ttl that ends
//!   them, so a lost "stop" never leaves a pad buzzing.
//!
//! - [`PadMapper`] is the one mapping from a platform's raw controller report
//!   to the wire snapshot (plan 05 M1): deadzone, trigger threshold, the
//!   Nintendo A/B swap and the gyro contribution. Swift, Kotlin and C# read
//!   their platform's values and call it, so the three of them cannot drift
//!   apart; `crates/viewer/tests/gamepad_vectors.json` is the contract they are
//!   all tested against.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use oyna_protocol::gamepad::{GamepadState, PAD_A, PAD_B, PAD_X, PAD_Y, PadKind, Rumble};

/// How often an unchanged pad state is repeated.
///
/// The host unplugs a pad after two seconds without a snapshot, and a lost
/// "release" is repaired by the next repeat, so this is the worst case for a
/// stuck button.
pub const PAD_KEEPALIVE: Duration = Duration::from_millis(50);

/// Fastest rate one pad's snapshot is sent at.
///
/// A high-rate controller reports at 1 kHz; coalescing to one snapshot per
/// millisecond keeps the sequence window small without losing a state.
pub const PAD_COALESCE: Duration = Duration::from_millis(1);

/// Most pads one viewer may attach (the wire's viewer-local index is 0-7).
pub const MAX_VIEWER_PADS: u8 = 8;

/// Radial deadzone, as a fraction of full deflection.
///
/// A stick inside it reads as centred; outside it the value is rescaled so the
/// output starts at zero at the edge, which is what keeps a worn stick from
/// drifting the camera.
pub const STICK_DEADZONE: f32 = 0.08;

/// A trigger below this reads as released.
///
/// Controllers rest a few counts above zero; without the threshold a game sees
/// a trigger held forever.
pub const TRIGGER_THRESHOLD: f32 = 0.02;

/// Degrees per second of rotation that deflect the gyro stick fully.
pub const GYRO_FULL_SCALE_DPS: f32 = 180.0;

/// One raw controller report, as a platform API delivers it.
///
/// The platform adapter only normalises: sticks to `-1..=1` with Y up, triggers
/// to `0..=1`, and its buttons into the protocol's [`oyna_protocol::gamepad`]
/// bit layout. Everything else is [`PadMapper`]'s job.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawPad {
    /// Viewer-local pad index, 0-7.
    pub pad: u8,
    /// What the person is holding.
    pub kind: PadKind,
    /// [`oyna_protocol::gamepad::PAD_A`] and friends, in the pad's own layout.
    pub buttons: u32,
    /// Left trigger, `0..=1`.
    pub left_trigger: f32,
    /// Right trigger, `0..=1`.
    pub right_trigger: f32,
    /// Left stick, `-1..=1`, Y up.
    pub left_stick: (f32, f32),
    /// Right stick, `-1..=1`, Y up.
    pub right_stick: (f32, f32),
}

impl RawPad {
    /// A pad with nothing pressed and both sticks centred.
    #[must_use]
    pub const fn neutral(pad: u8, kind: PadKind) -> Self {
        Self {
            pad,
            kind,
            buttons: 0,
            left_trigger: 0.0,
            right_trigger: 0.0,
            left_stick: (0.0, 0.0),
            right_stick: (0.0, 0.0),
        }
    }
}

/// One gyro sample: angular rate in degrees per second around the device's
/// axes, as the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GyroSample {
    /// Pitch rate (nose up positive).
    pub pitch: f32,
    /// Yaw rate (turning right positive).
    pub yaw: f32,
    /// Roll rate, unused by the mapper but kept for calibration.
    pub roll: f32,
}

/// Where the gyro's output goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GyroOutput {
    /// The right stick: works in every game.
    #[default]
    RightStick,
    /// Relative mouse motion, for a mouse-and-pad game. The shell reads it from
    /// [`PadMapper::gyro_mouse`] and sends it as pointer-locked motion.
    RelativeMouse,
}

/// How the gyro is mapped.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GyroConfig {
    /// Whether gyro aiming is on at all.
    pub enabled: bool,
    /// Degrees per second that deflect the stick fully.
    pub full_scale_dps: f32,
    /// Flip the pitch axis.
    pub invert_y: bool,
    /// Only aim while the modifier (LT or L1) is held, so the pad can be put
    /// down without the camera drifting.
    pub ratchet: bool,
    /// Where the output goes.
    pub output: GyroOutput,
}

impl Default for GyroConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            full_scale_dps: GYRO_FULL_SCALE_DPS,
            invert_y: false,
            ratchet: true,
            output: GyroOutput::RightStick,
        }
    }
}

/// The one mapping from a raw controller report to the wire snapshot.
///
/// One instance per attached pad. It holds the gyro's calibration and its
/// contribution to the right stick, so a platform adapter only has to call
/// [`PadMapper::gyro`] at the sensor rate and [`PadMapper::map`] at the pad
/// rate.
#[derive(Debug, Clone)]
pub struct PadMapper {
    kind: PadKind,
    deadzone: f32,
    trigger_threshold: f32,
    gyro: GyroConfig,
    /// The rate the pad reads while it is held still, subtracted from every
    /// sample. `None` until [`PadMapper::calibrate`] has run.
    bias: Option<GyroSample>,
    /// The gyro's contribution to the right stick, in wire units.
    gyro_stick: (i16, i16),
    /// The gyro's contribution as relative mouse motion, in pixels.
    gyro_mouse: (i16, i16),
}

impl PadMapper {
    /// A mapper for one pad kind with the default rules.
    #[must_use]
    pub fn new(kind: PadKind) -> Self {
        Self {
            kind,
            deadzone: STICK_DEADZONE,
            trigger_threshold: TRIGGER_THRESHOLD,
            gyro: GyroConfig::default(),
            bias: None,
            gyro_stick: (0, 0),
            gyro_mouse: (0, 0),
        }
    }

    /// Replaces the gyro settings.
    pub fn set_gyro(&mut self, config: GyroConfig) {
        self.gyro = config;
        if !config.enabled {
            self.gyro_stick = (0, 0);
            self.gyro_mouse = (0, 0);
        }
    }

    /// The gyro settings in force.
    #[must_use]
    pub const fn gyro_config(&self) -> GyroConfig {
        self.gyro
    }

    /// Records the rate the pad reads while it is held still.
    ///
    /// The shell calls this after a second of stillness on attach, and again
    /// when the person asks to re-centre.
    pub fn calibrate(&mut self, sample: GyroSample) {
        self.bias = Some(sample);
    }

    /// Whether the gyro has been calibrated.
    #[must_use]
    pub const fn is_calibrated(&self) -> bool {
        self.bias.is_some()
    }

    /// Feeds one gyro sample.
    ///
    /// `modifier_held` is the ratchet's gate (LT or L1). The contribution is
    /// merged into the next [`PadMapper::map`] call.
    pub fn gyro(&mut self, sample: GyroSample, modifier_held: bool) {
        if !self.gyro.enabled || (self.gyro.ratchet && !modifier_held) {
            self.gyro_stick = (0, 0);
            self.gyro_mouse = (0, 0);
            return;
        }
        let bias = self.bias.unwrap_or_default();
        let yaw = sample.yaw - bias.yaw;
        let pitch = sample.pitch - bias.pitch;
        let full_scale = if self.gyro.full_scale_dps > 0.0 {
            self.gyro.full_scale_dps
        } else {
            GYRO_FULL_SCALE_DPS
        };
        // Yaw turns the view right, which is +X on the right stick; pitch up
        // looks up, which is +Y (the wire's Y is up).
        let x = (yaw / full_scale).clamp(-1.0, 1.0);
        let mut y = (pitch / full_scale).clamp(-1.0, 1.0);
        if self.gyro.invert_y {
            y = -y;
        }
        match self.gyro.output {
            GyroOutput::RightStick => {
                self.gyro_stick = (to_wire(x), to_wire(y));
                self.gyro_mouse = (0, 0);
            }
            GyroOutput::RelativeMouse => {
                // A pixel per degree per second, so a slow turn is a slow pan.
                self.gyro_mouse = (
                    to_i16(yaw.round()),
                    to_i16(if self.gyro.invert_y {
                        pitch.round()
                    } else {
                        -pitch.round()
                    }),
                );
                self.gyro_stick = (0, 0);
            }
        }
    }

    /// The gyro's relative-mouse contribution since the last call, in pixels.
    ///
    /// Only meaningful with [`GyroOutput::RelativeMouse`]; the shell sends it as
    /// pointer-locked motion and the mapper forgets it.
    pub fn take_gyro_mouse(&mut self) -> (i16, i16) {
        std::mem::take(&mut self.gyro_mouse)
    }

    /// Maps one raw report to the wire snapshot.
    ///
    /// The gyro's contribution is added to the right stick and clamped, so a
    /// person can aim with the stick and the gyro at once.
    #[must_use]
    pub fn map(&self, raw: &RawPad) -> GamepadState {
        let buttons = self.buttons(raw);
        let (left_x, left_y) = deadzone(raw.left_stick, self.deadzone);
        let (right_x, right_y) = deadzone(raw.right_stick, self.deadzone);
        let (gyro_x, gyro_y) = self.gyro_stick;
        GamepadState {
            pad: raw.pad,
            buttons,
            left_trigger: trigger(raw.left_trigger, self.trigger_threshold),
            right_trigger: trigger(raw.right_trigger, self.trigger_threshold),
            left_stick_x: to_wire(left_x),
            left_stick_y: to_wire(left_y),
            right_stick_x: clamp_wire(i32::from(to_wire(right_x)) + i32::from(gyro_x)),
            right_stick_y: clamp_wire(i32::from(to_wire(right_y)) + i32::from(gyro_y)),
        }
    }

    /// The button mask, with the Nintendo layout swapped to Xbox positions.
    ///
    /// A Switch pad's bottom button is B and its right button is A; a game
    /// written for an Xbox pad expects the bottom button to be A, so the two
    /// pairs swap. Guide, Share and the paddles are the same everywhere.
    fn buttons(&self, raw: &RawPad) -> u32 {
        if self.kind != PadKind::Switch {
            return raw.buttons;
        }
        let mut buttons = raw.buttons & !(PAD_A | PAD_B | PAD_X | PAD_Y);
        if raw.buttons & PAD_A != 0 {
            buttons |= PAD_B;
        }
        if raw.buttons & PAD_B != 0 {
            buttons |= PAD_A;
        }
        if raw.buttons & PAD_X != 0 {
            buttons |= PAD_Y;
        }
        if raw.buttons & PAD_Y != 0 {
            buttons |= PAD_X;
        }
        buttons
    }
}

/// Applies the radial deadzone and rescales what is left.
///
/// The magnitude is clamped to the unit circle first, so a stick pushed into a
/// square gate's corner does not read faster on the diagonal than on an axis.
fn deadzone(stick: (f32, f32), deadzone: f32) -> (f32, f32) {
    let (x, y) = (stick.0.clamp(-1.0, 1.0), stick.1.clamp(-1.0, 1.0));
    let magnitude = x.hypot(y);
    if magnitude <= deadzone || magnitude == 0.0 {
        return (0.0, 0.0);
    }
    let clamped = magnitude.min(1.0);
    let scale = (clamped - deadzone) / (1.0 - deadzone) / magnitude;
    ((x * scale).clamp(-1.0, 1.0), (y * scale).clamp(-1.0, 1.0))
}

/// Scales a trigger to the wire's `0..=65535`, with the resting threshold.
fn trigger(value: f32, threshold: f32) -> u16 {
    let value = value.clamp(0.0, 1.0);
    if value <= threshold {
        return 0;
    }
    // Rescale so the threshold is the bottom of the range, not a step.
    let scaled = (value - threshold) / (1.0 - threshold);
    u16::try_from((scaled * 65_535.0).round() as i32).unwrap_or(u16::MAX)
}

/// `-1..=1` to the wire's `i16` range.
fn to_wire(value: f32) -> i16 {
    to_i16((value.clamp(-1.0, 1.0) * 32_767.0).round())
}

fn to_i16(value: f32) -> i16 {
    if value >= f32::from(i16::MAX) {
        i16::MAX
    } else if value <= f32::from(i16::MIN) {
        i16::MIN
    } else {
        value as i16
    }
}

fn clamp_wire(value: i32) -> i16 {
    i16::try_from(value.clamp(i32::from(i16::MIN), i32::from(i16::MAX))).unwrap_or(i16::MAX)
}

/// Truncates a pad name to the wire limit on a character boundary.
///
/// The name is cosmetic — it is what the host's device list shows — so a long
/// one is cut rather than refused, and the cut never splits a character.
#[must_use]
pub fn truncate_pad_name(name: &str) -> String {
    let limit = oyna_protocol::gamepad::MAX_PAD_NAME;
    if name.len() <= limit {
        return name.to_owned();
    }
    let mut end = limit;
    while end > 0 && !name.is_char_boundary(end) {
        end -= 1;
    }
    name.get(..end).unwrap_or_default().to_owned()
}

/// One attached pad and what the host has been told about it.
#[derive(Debug, Clone)]
struct Attached {
    kind: PadKind,
    name: String,
    /// The newest state the shell reported.
    state: GamepadState,
    /// The state last handed to the wire, or `None` before the first snapshot.
    sent: Option<GamepadState>,
    /// When the last snapshot left.
    last_sent: Option<Instant>,
}

/// The pads this viewer holds, and when each one's state is due.
///
/// A pad is identified by the viewer-local index the shell chose; the host maps
/// it to a player slot. The scheduler survives a resume (it lives in the
/// session, not the link), so a reconnected viewer re-attaches the same pads.
#[derive(Debug, Default)]
pub struct PadScheduler {
    pads: BTreeMap<u8, Attached>,
}

impl PadScheduler {
    /// A scheduler with no pads.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a pad the person is holding.
    ///
    /// Returns `false` for an index at or above [`MAX_VIEWER_PADS`] and for a
    /// pad that is already attached; the caller then sends no `PAD_ATTACH`.
    pub fn attach(&mut self, pad: u8, kind: PadKind, name: &str) -> bool {
        if pad >= MAX_VIEWER_PADS || self.pads.contains_key(&pad) {
            return false;
        }
        self.pads.insert(
            pad,
            Attached {
                kind,
                name: name.to_owned(),
                state: GamepadState::neutral(pad),
                sent: None,
                last_sent: None,
            },
        );
        true
    }

    /// Forgets a pad. Returns whether it was attached.
    pub fn detach(&mut self, pad: u8) -> bool {
        self.pads.remove(&pad).is_some()
    }

    /// How many pads are attached.
    ///
    /// The first one entering and the last one leaving are what drive the
    /// `ControllerConnected` mode source (Phase 3 plan 02 M4).
    #[must_use]
    pub fn count(&self) -> usize {
        self.pads.len()
    }

    /// Records one complete snapshot.
    ///
    /// Returns `false` when the pad is not attached, which is a shell bug: the
    /// snapshot is dropped rather than sent for a pad the host never heard of.
    pub fn update(&mut self, state: GamepadState) -> bool {
        let Some(attached) = self.pads.get_mut(&state.pad) else {
            return false;
        };
        attached.state = state;
        true
    }

    /// The pads to re-attach on a new link, as `(pad, kind, name)`.
    ///
    /// A resume is a new host session with an empty slot map, so the viewer
    /// repeats every `PAD_ATTACH` and the host rebuilds the same slots.
    #[must_use]
    pub fn attached(&self) -> Vec<(u8, PadKind, String)> {
        self.pads
            .iter()
            .map(|(&pad, attached)| (pad, attached.kind, attached.name.clone()))
            .collect()
    }

    /// Forces the next snapshot of every pad, for a link that just started.
    pub fn reset_sent(&mut self) {
        for attached in self.pads.values_mut() {
            attached.sent = None;
            attached.last_sent = None;
        }
    }

    /// The snapshots due at `now`, and marks them sent.
    ///
    /// A changed state is due once [`PAD_COALESCE`] has passed since the last
    /// snapshot; an unchanged one once [`PAD_KEEPALIVE`] has. A pad that was
    /// never sent is due at once.
    pub fn due(&mut self, now: Instant) -> Vec<GamepadState> {
        let mut due = Vec::new();
        for attached in self.pads.values_mut() {
            let changed = attached.sent != Some(attached.state);
            let ready = match attached.last_sent {
                None => true,
                Some(last) => {
                    let elapsed = now.saturating_duration_since(last);
                    if changed {
                        elapsed >= PAD_COALESCE
                    } else {
                        elapsed >= PAD_KEEPALIVE
                    }
                }
            };
            if ready {
                attached.sent = Some(attached.state);
                attached.last_sent = Some(now);
                due.push(attached.state);
            }
        }
        due
    }

    /// The newest state of one pad, if it is attached.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn state(&self, pad: u8) -> Option<GamepadState> {
        self.pads.get(&pad).map(|attached| attached.state)
    }

    /// How many pads are attached.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.pads.len()
    }

    /// Whether no pad is attached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pads.is_empty()
    }
}

/// One motor pair the host asked for, and when it stops being valid.
#[derive(Debug, Clone, Copy)]
struct Motor {
    low: u16,
    high: u16,
    expires: Instant,
}

/// The rumble the host asked for, with the ttl that ends it.
///
/// The host repeats a non-zero command every 100 ms with a fresh
/// [`oyna_protocol::gamepad::RUMBLE_TTL_MS`], so a lost datagram costs one
/// repeat. A command that never arrives again stops the motors when its ttl
/// passes, which is what keeps a pad from buzzing after a dropout.
#[derive(Debug, Default)]
pub struct RumbleIn {
    motors: BTreeMap<u8, Motor>,
}

impl RumbleIn {
    /// A state with every motor stopped.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies one command.
    ///
    /// Returns the motors to drive when the level changed, and `None` for a
    /// repeat of the level already running (the ttl is still extended) and for
    /// a stop of a pad that was not buzzing.
    pub fn apply(&mut self, command: Rumble, now: Instant) -> Option<(u8, u16, u16)> {
        // A zero ttl is not a duration; treat it as a stop rather than as a
        // command that expires before it is applied.
        if command.is_stop() || command.ttl_ms == 0 {
            return self.stop(command.pad);
        }
        let expires = now + Duration::from_millis(u64::from(command.ttl_ms));
        if let Some(motor) = self.motors.get_mut(&command.pad) {
            let changed = motor.low != command.low || motor.high != command.high;
            motor.low = command.low;
            motor.high = command.high;
            motor.expires = expires;
            return changed.then_some((command.pad, command.low, command.high));
        }
        self.motors.insert(
            command.pad,
            Motor {
                low: command.low,
                high: command.high,
                expires,
            },
        );
        Some((command.pad, command.low, command.high))
    }

    /// Stops one pad's motors. Returns the stop to drive, if it was buzzing.
    pub fn stop(&mut self, pad: u8) -> Option<(u8, u16, u16)> {
        self.motors.remove(&pad).map(|_| (pad, 0, 0))
    }

    /// Stops every motor whose ttl has passed.
    pub fn expire(&mut self, now: Instant) -> Vec<(u8, u16, u16)> {
        let expired: Vec<u8> = self
            .motors
            .iter()
            .filter(|(_, motor)| now >= motor.expires)
            .map(|(&pad, _)| pad)
            .collect();
        expired
            .into_iter()
            .filter_map(|pad| self.stop(pad))
            .collect()
    }

    /// Whether any motor is running.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.motors.is_empty()
    }

    /// The level one pad's motors are at, if they are running.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn level(&self, pad: u8) -> Option<(u16, u16)> {
        self.motors.get(&pad).map(|motor| (motor.low, motor.high))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use oyna_protocol::gamepad::{PAD_A, PAD_B, RUMBLE_TTL_MS};

    fn pressed(pad: u8, buttons: u32) -> GamepadState {
        GamepadState {
            buttons,
            ..GamepadState::neutral(pad)
        }
    }

    #[test]
    fn a_new_pad_is_due_at_once_and_then_only_on_a_change() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        assert!(pads.attach(0, PadKind::Xbox, "Xbox Wireless Controller"));
        assert_eq!(pads.due(now), vec![GamepadState::neutral(0)]);
        // Nothing changed and the keep-alive has not come round yet.
        assert_eq!(pads.due(now + Duration::from_millis(10)), Vec::new());
        // A change goes out within the coalescing window.
        assert!(pads.update(pressed(0, PAD_A)));
        assert_eq!(pads.due(now + Duration::from_micros(500)), Vec::new());
        assert_eq!(
            pads.due(now + PAD_COALESCE),
            vec![pressed(0, PAD_A)],
            "a change is sent once the millisecond has passed"
        );
    }

    #[test]
    fn an_unchanged_state_is_repeated_every_fifty_milliseconds() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "pad");
        pads.due(now);
        assert_eq!(pads.due(now + Duration::from_millis(49)), Vec::new());
        assert_eq!(
            pads.due(now + PAD_KEEPALIVE),
            vec![GamepadState::neutral(0)],
            "the keep-alive repairs a lost release"
        );
    }

    #[test]
    fn a_thousand_hertz_controller_costs_one_snapshot_per_millisecond() {
        let mut pads = PadScheduler::new();
        let start = Instant::now();
        pads.attach(0, PadKind::Xbox, "pad");
        pads.due(start);
        let mut sent = 0;
        for step in 1..=1000u32 {
            let now = start + Duration::from_micros(u64::from(step) * 100);
            pads.update(pressed(0, if step % 2 == 0 { PAD_A } else { PAD_B }));
            sent += pads.due(now).len();
        }
        // 100 ms of 1 kHz reports, at most one snapshot per millisecond.
        assert!(sent <= 100, "sent {sent} snapshots in 100 ms");
        assert!(sent >= 90, "sent only {sent} snapshots in 100 ms");
    }

    #[test]
    fn two_pads_are_scheduled_independently() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "first");
        pads.attach(1, PadKind::PlayStation, "second");
        let first = pads.due(now);
        assert_eq!(first.len(), 2);
        assert!(pads.update(pressed(1, PAD_B)));
        let due = pads.due(now + PAD_COALESCE);
        assert_eq!(due, vec![pressed(1, PAD_B)], "only the pad that changed");
    }

    #[test]
    fn a_pad_index_at_or_above_the_cap_is_refused_and_a_repeat_keeps_the_pad() {
        let mut pads = PadScheduler::new();
        assert!(!pads.attach(MAX_VIEWER_PADS, PadKind::Xbox, "too many"));
        assert!(pads.attach(0, PadKind::Xbox, "pad"));
        assert!(!pads.attach(0, PadKind::Xbox, "again"));
        assert_eq!(pads.len(), 1);
        assert!(pads.detach(0));
        assert!(!pads.detach(0));
        assert!(pads.is_empty());
    }

    #[test]
    fn a_snapshot_for_an_unattached_pad_is_refused() {
        let mut pads = PadScheduler::new();
        assert!(!pads.update(pressed(3, PAD_A)));
        assert!(pads.state(3).is_none());
    }

    #[test]
    fn a_resume_re_attaches_every_pad_and_forces_a_snapshot() {
        let mut pads = PadScheduler::new();
        let now = Instant::now();
        pads.attach(0, PadKind::Xbox, "first");
        pads.attach(2, PadKind::Switch, "second");
        pads.due(now);
        assert_eq!(pads.due(now + Duration::from_millis(10)), Vec::new());
        assert_eq!(
            pads.attached(),
            vec![
                (0, PadKind::Xbox, String::from("first")),
                (2, PadKind::Switch, String::from("second")),
            ]
        );
        pads.reset_sent();
        assert_eq!(
            pads.due(now + Duration::from_millis(10)).len(),
            2,
            "a new link sends every pad at once"
        );
    }

    #[test]
    fn rumble_runs_until_its_ttl_passes() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        let command = Rumble {
            pad: 0,
            low: 40_000,
            high: 10_000,
            ttl_ms: RUMBLE_TTL_MS,
        };
        assert_eq!(rumble.apply(command, now), Some((0, 40_000, 10_000)));
        assert!(rumble.is_active());
        // A repeat of the same level extends the ttl without re-driving it.
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(100)),
            None
        );
        assert!(
            rumble.expire(now + Duration::from_millis(300)).is_empty(),
            "the repeat pushed the deadline out"
        );
        assert_eq!(
            rumble.expire(now + Duration::from_millis(350)),
            vec![(0, 0, 0)],
            "a lost stop ends within the ttl"
        );
        assert!(!rumble.is_active());
    }

    #[test]
    fn a_changed_level_is_driven_again_and_a_stop_is_sent_once() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        let mut command = Rumble {
            pad: 1,
            low: 1_000,
            high: 0,
            ttl_ms: RUMBLE_TTL_MS,
        };
        assert_eq!(rumble.apply(command, now), Some((1, 1_000, 0)));
        command.low = 60_000;
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(100)),
            Some((1, 60_000, 0))
        );
        command.low = 0;
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(200)),
            Some((1, 0, 0))
        );
        assert_eq!(
            rumble.apply(command, now + Duration::from_millis(300)),
            None,
            "a second stop has nothing to stop"
        );
        assert_eq!(rumble.level(1), None);
    }

    #[test]
    fn the_gyro_drives_the_right_stick_only_while_the_modifier_is_held() {
        let mut mapper = PadMapper::new(PadKind::Xbox);
        mapper.set_gyro(GyroConfig {
            enabled: true,
            ..GyroConfig::default()
        });
        let raw = RawPad::neutral(0, PadKind::Xbox);
        // Ratcheted: a sample with the modifier up contributes nothing.
        mapper.gyro(
            GyroSample {
                yaw: 90.0,
                ..GyroSample::default()
            },
            false,
        );
        assert_eq!(mapper.map(&raw).right_stick_x, 0);
        // Held: half of full scale is half the stick.
        mapper.gyro(
            GyroSample {
                yaw: 90.0,
                ..GyroSample::default()
            },
            true,
        );
        let state = mapper.map(&raw);
        assert!(
            (i32::from(state.right_stick_x) - 16_384).abs() <= 2,
            "yaw 90 of 180 is half the stick, got {}",
            state.right_stick_x
        );
        assert_eq!(state.right_stick_y, 0);
        // The left stick is untouched by the gyro.
        assert_eq!(state.left_stick_x, 0);
    }

    #[test]
    fn the_gyro_subtracts_its_calibration_and_can_invert_pitch() {
        let mut mapper = PadMapper::new(PadKind::Xbox);
        mapper.set_gyro(GyroConfig {
            enabled: true,
            invert_y: true,
            ratchet: false,
            ..GyroConfig::default()
        });
        mapper.calibrate(GyroSample {
            pitch: 5.0,
            yaw: -3.0,
            roll: 0.0,
        });
        assert!(mapper.is_calibrated());
        // A sample equal to the bias is stillness, not motion.
        mapper.gyro(
            GyroSample {
                pitch: 5.0,
                yaw: -3.0,
                roll: 0.0,
            },
            false,
        );
        assert_eq!(
            mapper.map(&RawPad::neutral(0, PadKind::Xbox)).right_stick_x,
            0
        );
        // Pitch up with invert_y looks down.
        mapper.gyro(
            GyroSample {
                pitch: 95.0,
                yaw: -3.0,
                roll: 0.0,
            },
            false,
        );
        let state = mapper.map(&RawPad::neutral(0, PadKind::Xbox));
        assert!(
            state.right_stick_y < -16_000,
            "inverted pitch is negative, got {}",
            state.right_stick_y
        );
    }

    #[test]
    fn the_gyro_adds_to_the_stick_and_clamps() {
        let mut mapper = PadMapper::new(PadKind::Xbox);
        mapper.set_gyro(GyroConfig {
            enabled: true,
            ratchet: false,
            ..GyroConfig::default()
        });
        mapper.gyro(
            GyroSample {
                yaw: 180.0,
                ..GyroSample::default()
            },
            false,
        );
        let mut raw = RawPad::neutral(0, PadKind::Xbox);
        raw.right_stick = (1.0, 0.0);
        assert_eq!(
            mapper.map(&raw).right_stick_x,
            i16::MAX,
            "stick plus gyro clamps instead of wrapping"
        );
    }

    #[test]
    fn relative_mouse_output_is_taken_once() {
        let mut mapper = PadMapper::new(PadKind::Xbox);
        mapper.set_gyro(GyroConfig {
            enabled: true,
            ratchet: false,
            output: GyroOutput::RelativeMouse,
            ..GyroConfig::default()
        });
        mapper.gyro(
            GyroSample {
                yaw: 12.0,
                pitch: 4.0,
                roll: 0.0,
            },
            false,
        );
        assert_eq!(mapper.take_gyro_mouse(), (12, -4));
        assert_eq!(mapper.take_gyro_mouse(), (0, 0), "taken once");
        // The stick is not driven in this mode.
        assert_eq!(
            mapper.map(&RawPad::neutral(0, PadKind::Xbox)).right_stick_x,
            0
        );
    }

    #[test]
    fn a_disabled_gyro_contributes_nothing() {
        let mut mapper = PadMapper::new(PadKind::Xbox);
        mapper.gyro(
            GyroSample {
                yaw: 180.0,
                ..GyroSample::default()
            },
            true,
        );
        assert_eq!(
            mapper.map(&RawPad::neutral(0, PadKind::Xbox)).right_stick_x,
            0
        );
    }

    #[test]
    fn a_zero_ttl_is_a_stop_and_pads_do_not_share_motors() {
        let mut rumble = RumbleIn::new();
        let now = Instant::now();
        rumble.apply(
            Rumble {
                pad: 0,
                low: 5,
                high: 5,
                ttl_ms: RUMBLE_TTL_MS,
            },
            now,
        );
        rumble.apply(
            Rumble {
                pad: 1,
                low: 7,
                high: 7,
                ttl_ms: RUMBLE_TTL_MS,
            },
            now,
        );
        assert_eq!(rumble.level(0), Some((5, 5)));
        assert_eq!(rumble.level(1), Some((7, 7)));
        assert_eq!(
            rumble.apply(
                Rumble {
                    pad: 0,
                    low: 9,
                    high: 9,
                    ttl_ms: 0,
                },
                now
            ),
            Some((0, 0, 0))
        );
        assert_eq!(rumble.level(1), Some((7, 7)), "the other pad keeps going");
    }
}
