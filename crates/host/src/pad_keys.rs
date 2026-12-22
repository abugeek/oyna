//! Controllers as keyboard and mouse, for a host with no virtual pad.
//!
//! A Mac cannot get a virtual game controller without an entitlement Apple
//! grants on request (`com.apple.developer.hid.virtual.device`). Until this
//! app has one, a pad (a real controller on the phone, or the phone's touch
//! controls) drives the Mac the way most Mac games and apps already expect:
//!
//! | Pad | Mac |
//! | --- | --- |
//! | Left stick | W A S D |
//! | Right stick | mouse |
//! | D-pad | arrow keys |
//! | A | Space |
//! | B | Escape |
//! | X | E |
//! | Y | F |
//! | LB / RB | Q / R |
//! | LT / RT | right / left click |
//! | Left stick press | Shift |
//! | Right stick press | Control |
//! | Start | Return |
//! | Back | Tab |
//!
//! Because a pad here types and clicks, a session needs keyboard and pointer
//! permission to use it, not just "controller only" (see
//! [`GamepadSource::acts_as_keyboard`]).
//!
//! [`PadKeys`] is the sans-IO translation and holds no clock: the sink passes
//! the time of each snapshot. Snapshots arrive on change and at least every
//! 50 ms while a pad is attached (the viewer's keep-alive), which is what
//! moves the mouse while the right stick is held still.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use oyna_protocol::{
    GamepadState, PAD_A, PAD_B, PAD_BACK, PAD_DPAD_DOWN, PAD_DPAD_LEFT, PAD_DPAD_RIGHT,
    PAD_DPAD_UP, PAD_LEFT_SHOULDER, PAD_LEFT_THUMB, PAD_RIGHT_SHOULDER, PAD_RIGHT_THUMB, PAD_START,
    PAD_X, PAD_Y, PadKind,
};

use crate::backend::{
    ControllerDriver, GamepadSink, GamepadSource, InputSink, InputSource, RumbleCallback,
};

const SPACE: u32 = 0x0020;
const ESCAPE: u32 = 0xff1b;
const RETURN: u32 = 0xff0d;
const TAB: u32 = 0xff09;
const SHIFT_L: u32 = 0xffe1;
const CONTROL_L: u32 = 0xffe3;
const LEFT: u32 = 0xff51;
const UP: u32 = 0xff52;
const RIGHT: u32 = 0xff53;
const DOWN: u32 = 0xff54;
const KEY_W: u32 = 0x0077;
const KEY_A: u32 = 0x0061;
const KEY_S: u32 = 0x0073;
const KEY_D: u32 = 0x0064;
const KEY_E: u32 = 0x0065;
const KEY_F: u32 = 0x0066;
const KEY_Q: u32 = 0x0071;
const KEY_R: u32 = 0x0072;

/// Pad buttons and the key each one holds.
const BUTTON_KEYS: [(u32, u32); 14] = [
    (PAD_A, SPACE),
    (PAD_B, ESCAPE),
    (PAD_X, KEY_E),
    (PAD_Y, KEY_F),
    (PAD_LEFT_SHOULDER, KEY_Q),
    (PAD_RIGHT_SHOULDER, KEY_R),
    (PAD_LEFT_THUMB, SHIFT_L),
    (PAD_RIGHT_THUMB, CONTROL_L),
    (PAD_START, RETURN),
    (PAD_BACK, TAB),
    (PAD_DPAD_UP, UP),
    (PAD_DPAD_DOWN, DOWN),
    (PAD_DPAD_LEFT, LEFT),
    (PAD_DPAD_RIGHT, RIGHT),
];

/// Half a stick's travel presses a direction key.
const MOVE_THRESHOLD: i32 = 16_384;
/// The right stick ignores this much travel, so a resting stick never drifts.
const LOOK_DEADZONE: f32 = 0.15;
/// Pixels per second at full right-stick travel.
const LOOK_SPEED: f32 = 1_400.0;
/// A gap longer than this is a stall, not motion to catch up on.
const MAX_STEP: Duration = Duration::from_millis(60);
/// A trigger past half presses its mouse button.
const TRIGGER_THRESHOLD: u16 = 32_768;

/// RFB mouse button bits, as [`InputSink`] takes them.
const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 4;

/// What one pad holds and where its mouse motion stands.
#[derive(Debug, Default, Clone)]
pub struct PadKeys {
    keys: Vec<u32>,
    buttons: u8,
    last: Option<Instant>,
    carry_x: f32,
    carry_y: f32,
}

/// What [`PadKeys`] asks the injector to do for one snapshot.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PadOutput {
    /// Keys to press, then keys to release.
    pub pressed: Vec<u32>,
    pub released: Vec<u32>,
    /// Mouse motion in pixels.
    pub dx: i16,
    pub dy: i16,
    /// The mouse buttons the pad holds now.
    pub buttons: u8,
    /// Whether the mouse needs an event (motion or a button change).
    pub pointer: bool,
}

impl PadKeys {
    /// The keys this pad holds right now.
    #[must_use]
    pub fn held(&self) -> &[u32] {
        &self.keys
    }

    /// Translates one snapshot taken at `now`.
    pub fn update(&mut self, state: &GamepadState, now: Instant) -> PadOutput {
        let wanted = Self::keys_for(state);
        let pressed: Vec<u32> = wanted
            .iter()
            .copied()
            .filter(|key| !self.keys.contains(key))
            .collect();
        let released: Vec<u32> = self
            .keys
            .iter()
            .copied()
            .filter(|key| !wanted.contains(key))
            .collect();
        self.keys = wanted;

        let mut buttons = 0;
        if state.right_trigger >= TRIGGER_THRESHOLD {
            buttons |= BUTTON_LEFT;
        }
        if state.left_trigger >= TRIGGER_THRESHOLD {
            buttons |= BUTTON_RIGHT;
        }

        let step = self
            .last
            .map_or(Duration::ZERO, |last| now.saturating_duration_since(last))
            .min(MAX_STEP);
        self.last = Some(now);
        let seconds = step.as_secs_f32();
        let x = Self::look(state.right_stick_x);
        // Up on the stick is positive; up on the screen is negative.
        let y = -Self::look(state.right_stick_y);
        self.carry_x += x * LOOK_SPEED * seconds;
        self.carry_y += y * LOOK_SPEED * seconds;
        let dx = Self::take_whole(&mut self.carry_x);
        let dy = Self::take_whole(&mut self.carry_y);
        if x == 0.0 {
            self.carry_x = 0.0;
        }
        if y == 0.0 {
            self.carry_y = 0.0;
        }

        let pointer = dx != 0 || dy != 0 || buttons != self.buttons;
        self.buttons = buttons;
        PadOutput {
            pressed,
            released,
            dx,
            dy,
            buttons,
            pointer,
        }
    }

    /// Lets go of everything: the pad was unplugged or the viewer left.
    pub fn release(&mut self) -> PadOutput {
        let released = std::mem::take(&mut self.keys);
        let pointer = self.buttons != 0;
        self.buttons = 0;
        self.last = None;
        self.carry_x = 0.0;
        self.carry_y = 0.0;
        PadOutput {
            pressed: Vec::new(),
            released,
            dx: 0,
            dy: 0,
            buttons: 0,
            pointer,
        }
    }

    fn keys_for(state: &GamepadState) -> Vec<u32> {
        let mut keys: Vec<u32> = BUTTON_KEYS
            .iter()
            .filter(|(button, _)| state.buttons & button != 0)
            .map(|(_, key)| *key)
            .collect();
        let x = i32::from(state.left_stick_x);
        let y = i32::from(state.left_stick_y);
        if y >= MOVE_THRESHOLD {
            keys.push(KEY_W);
        }
        if y <= -MOVE_THRESHOLD {
            keys.push(KEY_S);
        }
        if x <= -MOVE_THRESHOLD {
            keys.push(KEY_A);
        }
        if x >= MOVE_THRESHOLD {
            keys.push(KEY_D);
        }
        keys
    }

    /// Stick travel past the deadzone, rescaled to `-1..=1` and curved so
    /// small moves aim finely.
    fn look(raw: i16) -> f32 {
        let value = f32::from(raw) / 32_767.0;
        let magnitude = value.abs().min(1.0);
        if magnitude <= LOOK_DEADZONE {
            return 0.0;
        }
        let scaled = (magnitude - LOOK_DEADZONE) / (1.0 - LOOK_DEADZONE);
        (scaled * scaled).copysign(value)
    }

    /// Takes the whole pixels out of `carry`, leaving the fraction.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "clamped to the i16 range first"
    )]
    fn take_whole(carry: &mut f32) -> i16 {
        let whole = carry
            .trunc()
            .clamp(f32::from(i16::MIN), f32::from(i16::MAX));
        *carry -= whole;
        whole as i16
    }
}

/// A [`GamepadSource`] whose pads type and click through an [`InputSource`].
pub struct KeyboardPads {
    input: Arc<dyn InputSource>,
}

impl KeyboardPads {
    #[must_use]
    pub fn new(input: Arc<dyn InputSource>) -> Self {
        Self { input }
    }
}

impl std::fmt::Debug for KeyboardPads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyboardPads").finish_non_exhaustive()
    }
}

impl GamepadSource for KeyboardPads {
    fn acts_as_keyboard(&self) -> bool {
        true
    }

    fn open(&self, _rumble: RumbleCallback) -> Box<dyn GamepadSink> {
        Box::new(KeyboardPadSink {
            input: None,
            source: Arc::clone(&self.input),
            pads: BTreeMap::new(),
            held: BTreeMap::new(),
        })
    }

    fn driver(&self) -> ControllerDriver {
        ControllerDriver::Ready {
            version: "keyboard and mouse".to_owned(),
        }
    }
}

/// The sink [`KeyboardPads`] hands out. It opens its injector on the first
/// pad, so a host nobody plays on never touches input.
pub struct KeyboardPadSink {
    input: Option<Box<dyn InputSink>>,
    source: Arc<dyn InputSource>,
    pads: BTreeMap<u8, PadKeys>,
    /// How many pads hold each key, so two players on one key release it
    /// only when both let go.
    held: BTreeMap<u32, u8>,
}

impl std::fmt::Debug for KeyboardPadSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyboardPadSink")
            .field("pads", &self.pads)
            .field("held", &self.held)
            .finish_non_exhaustive()
    }
}

impl KeyboardPadSink {
    fn apply(&mut self, output: &PadOutput) {
        let input = self.input.get_or_insert_with(|| self.source.open(1, 1));
        for key in &output.released {
            if let Some(count) = self.held.get_mut(key) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    self.held.remove(key);
                    input.key(false, *key);
                }
            }
        }
        for key in &output.pressed {
            let count = self.held.entry(*key).or_insert(0);
            *count = count.saturating_add(1);
            if *count == 1 {
                input.key(true, *key);
            }
        }
        if output.pointer {
            // Every pad's buttons together: one player letting go must not
            // release another's held click.
            let buttons = self.pads.values().fold(0, |mask, pad| mask | pad.buttons);
            input.relative_pointer(buttons, output.dx, output.dy, 0, 0);
        }
    }
}

impl GamepadSink for KeyboardPadSink {
    fn attach(&mut self, slot: u8, _kind: PadKind, _name: &str) -> bool {
        self.pads.entry(slot).or_default();
        true
    }

    fn update(&mut self, slot: u8, state: &GamepadState) {
        let Some(pad) = self.pads.get_mut(&slot) else {
            return;
        };
        let output = pad.update(state, Instant::now());
        self.apply(&output);
    }

    fn detach(&mut self, slot: u8) {
        let Some(mut pad) = self.pads.remove(&slot) else {
            return;
        };
        let output = pad.release();
        self.apply(&output);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn state() -> GamepadState {
        GamepadState::neutral(0)
    }

    #[test]
    fn buttons_and_the_left_stick_hold_keys_until_released() {
        let start = Instant::now();
        let mut pad = PadKeys::default();
        let mut pressed = state();
        pressed.buttons = PAD_A | PAD_DPAD_UP;
        pressed.left_stick_y = 30_000;
        let output = pad.update(&pressed, start);
        assert_eq!(output.pressed, vec![SPACE, UP, KEY_W]);
        assert_eq!(output.released, Vec::<u32>::new());

        // The same snapshot again (a keep-alive) presses nothing twice.
        let again = pad.update(&pressed, start + Duration::from_millis(50));
        assert!(again.pressed.is_empty() && again.released.is_empty());

        let output = pad.update(&state(), start + Duration::from_millis(100));
        assert_eq!(output.released, vec![SPACE, UP, KEY_W]);
        assert_eq!(pad.held(), &[] as &[u32]);
    }

    #[test]
    fn a_small_left_stick_move_presses_nothing() {
        let mut pad = PadKeys::default();
        let mut drift = state();
        drift.left_stick_x = 4_000;
        drift.left_stick_y = -9_000;
        assert_eq!(
            pad.update(&drift, Instant::now()).pressed,
            Vec::<u32>::new()
        );
    }

    #[test]
    fn the_right_stick_moves_the_mouse_over_time_and_rests_still() {
        let start = Instant::now();
        let mut pad = PadKeys::default();
        let mut look = state();
        look.right_stick_x = 32_767;
        look.right_stick_y = 32_767;
        // The first snapshot has no earlier time to measure from.
        assert_eq!(pad.update(&look, start).dx, 0);
        let output = pad.update(&look, start + Duration::from_millis(50));
        assert_eq!(output.dx, 70);
        // Up on the stick moves the pointer up the screen.
        assert_eq!(output.dy, -70);
        assert!(output.pointer);

        // A long stall moves no further than one step's worth.
        let stalled = pad.update(&look, start + Duration::from_secs(5));
        assert_eq!(stalled.dx, 84);

        let mut resting = state();
        resting.right_stick_x = 3_000;
        let output = pad.update(&resting, start + Duration::from_millis(5_050));
        assert_eq!((output.dx, output.dy), (0, 0));
        assert!(!output.pointer);
    }

    #[test]
    fn triggers_click_and_release() {
        let start = Instant::now();
        let mut pad = PadKeys::default();
        let mut fire = state();
        fire.right_trigger = 60_000;
        let output = pad.update(&fire, start);
        assert_eq!(output.buttons, BUTTON_LEFT);
        assert!(output.pointer);
        let output = pad.release();
        assert_eq!(output.buttons, 0);
        assert!(output.pointer);
    }

    #[derive(Default)]
    struct Recorded {
        keys: Vec<(bool, u32)>,
        pointer: Vec<(u8, i16, i16)>,
    }

    struct Recorder(Arc<Mutex<Recorded>>);

    impl InputSink for Recorder {
        fn pointer(&mut self, _buttons: u8, _x: u16, _y: u16) {}
        fn relative_pointer(&mut self, buttons: u8, dx: i16, dy: i16, _sx: i16, _sy: i16) {
            self.0.lock().unwrap().pointer.push((buttons, dx, dy));
        }
        fn scroll(&mut self, _scroll_x: i16, _scroll_y: i16) {}
        fn key(&mut self, down: bool, keysym: u32) {
            self.0.lock().unwrap().keys.push((down, keysym));
        }
        fn release_all(&mut self) {}
    }

    struct Source(Arc<Mutex<Recorded>>);

    impl InputSource for Source {
        fn open(&self, _width: u32, _height: u32) -> Box<dyn InputSink> {
            Box::new(Recorder(Arc::clone(&self.0)))
        }
    }

    #[test]
    fn two_pads_on_one_key_release_it_when_both_let_go_and_detach_releases_everything() {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let source = KeyboardPads::new(Arc::new(Source(Arc::clone(&recorded))));
        assert!(source.acts_as_keyboard());
        let mut sink = source.open(Arc::new(|_, _, _| {}));
        assert!(sink.attach(0, PadKind::Xbox, "Pad"));
        assert!(sink.attach(1, PadKind::Touch, "Touch"));
        let mut jump = state();
        jump.buttons = PAD_A;
        sink.update(0, &jump);
        sink.update(1, &jump);
        sink.update(0, &state());
        assert_eq!(recorded.lock().unwrap().keys, vec![(true, SPACE)]);

        let mut fire = state();
        fire.buttons = PAD_A;
        fire.right_trigger = u16::MAX;
        sink.update(1, &fire);
        sink.detach(1);
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.keys, vec![(true, SPACE), (false, SPACE)]);
        assert_eq!(recorded.pointer.first().map(|p| p.0), Some(BUTTON_LEFT));
        assert_eq!(recorded.pointer.last().map(|p| p.0), Some(0));
    }

    #[test]
    fn a_slot_that_was_never_attached_is_ignored() {
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let source = KeyboardPads::new(Arc::new(Source(Arc::clone(&recorded))));
        let mut sink = source.open(Arc::new(|_, _, _| {}));
        let mut jump = state();
        jump.buttons = PAD_A;
        sink.update(3, &jump);
        sink.detach(3);
        assert_eq!(recorded.lock().unwrap().keys, Vec::new());
    }
}
