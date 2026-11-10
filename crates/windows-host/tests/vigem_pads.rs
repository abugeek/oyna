//! The ViGEmBus sink against the real driver (Phase 3 plan 04 M2 and M3).
//!
//! Opt-in behind `--features vigem-tests`: these plug a real virtual controller
//! and read it back through XInput, so they need ViGEmBus installed and a
//! desktop session. A machine without the driver must fail loudly rather than
//! skip, which is why this is a feature and not a runtime check.
//!
//! Run on the rig with:
//!
//! ```text
//! cargo test -p oyna-windows-host --features vigem-tests --test vigem_pads
//! ```

#![cfg(all(target_os = "windows", feature = "vigem-tests"))]
// One Win32 call, with the safety argument written at the call site.
#![allow(unsafe_code)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use oyna_host_engine::GamepadSource;
use oyna_protocol::gamepad::{GamepadState, PAD_A, PAD_B, PadKind};
use oyna_windows_host::gamepad::WindowsGamepads;
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_STATE, XINPUT_VIBRATION, XInputGetState, XInputSetState,
};

/// How long a virtual pad may take to appear, change or vanish.
const SETTLE: Duration = Duration::from_secs(3);

/// The XInput pad space is global: four slots for the whole machine. These
/// tests plug real pads into it, so they must not overlap — `four_pads` alone
/// fills every slot, and a test running beside it would find none free.
static PAD_SPACE: Mutex<()> = Mutex::new(());

/// Holds the pad space for one test. A poisoned lock is taken anyway: a panic
/// in one test must not turn the rest into failures.
fn exclusive() -> std::sync::MutexGuard<'static, ()> {
    PAD_SPACE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The buttons XInput reports for one user index, or `None` when no pad is
/// plugged into it.
fn xinput_buttons(index: u32) -> Option<u16> {
    // SAFETY: `XINPUT_STATE` is a plain C struct of integers; all-zero is a
    // valid value and `XInputGetState` overwrites it on success.
    let mut state: XINPUT_STATE = unsafe { std::mem::zeroed() };
    // SAFETY: `XInputGetState` writes one `XINPUT_STATE` into a value this frame
    // owns and reads nothing else.
    let result = unsafe { XInputGetState(index, &raw mut state) };
    (result == 0).then_some(state.Gamepad.wButtons)
}

/// Every user index that currently has a pad.
fn plugged() -> Vec<u32> {
    (0..4)
        .filter(|index| xinput_buttons(*index).is_some())
        .collect()
}

/// Polls `check` until it holds, or panics with `what` after [`SETTLE`].
fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {what}");
}

fn state(buttons: u32) -> GamepadState {
    GamepadState {
        buttons,
        ..GamepadState::neutral(0)
    }
}

#[test]
fn the_driver_is_available() {
    assert!(
        WindowsGamepads.available(),
        "ViGEmBus is not installed; install it before running --features vigem-tests"
    );
}

#[test]
fn a_plugged_pad_appears_in_xinput_and_carries_the_buttons() {
    let _gate = exclusive();
    let before = plugged();
    let rumbles = Arc::new(Mutex::new(Vec::new()));
    let sink_rumble = Arc::clone(&rumbles);
    let mut sink = WindowsGamepads.open(Arc::new(move |slot, low, high| {
        if let Ok(mut queue) = sink_rumble.lock() {
            queue.push((slot, low, high));
        }
    }));

    assert!(sink.attach(0, PadKind::Xbox, "oyna test pad"), "attach");

    // The pad takes the next free XInput index, which is not necessarily 0.
    wait_for("the virtual pad to appear in XInput", || {
        plugged().len() > before.len()
    });
    let index = *plugged()
        .iter()
        .find(|index| !before.contains(index))
        .expect("a new pad index");

    sink.update(0, &state(PAD_A));
    wait_for("A to reach XInput", || {
        xinput_buttons(index).is_some_and(|buttons| buttons & 0x1000 != 0)
    });

    // A different button, so the test cannot pass on a stuck bit.
    sink.update(0, &state(PAD_B));
    wait_for("B to replace A", || {
        xinput_buttons(index).is_some_and(|buttons| buttons & 0x2000 != 0 && buttons & 0x1000 == 0)
    });

    sink.update(0, &state(0));
    wait_for("the buttons to release", || {
        xinput_buttons(index).is_some_and(|buttons| buttons == 0)
    });

    sink.detach(0);
    wait_for("the virtual pad to unplug", || {
        xinput_buttons(index).is_none()
    });
}

#[test]
fn four_pads_get_four_slots() {
    let _gate = exclusive();
    let before = plugged();
    let mut sink = WindowsGamepads.open(Arc::new(|_, _, _| {}));
    for slot in 0..4u8 {
        assert!(
            sink.attach(slot, PadKind::Xbox, "oyna test pad"),
            "slot {slot}"
        );
    }
    wait_for("four virtual pads", || plugged().len() >= before.len() + 4);
    for slot in 0..4u8 {
        sink.detach(slot);
    }
    wait_for("the four virtual pads to unplug", || {
        plugged().len() == before.len()
    });
}

/// Phase 3 plan 04 M3: rumble a game asks for reaches the viewer.
///
/// A game sets vibration with `XInputSetState`; ViGEmBus forwards it to the bus
/// client that plugged the pad, which is us. Driving it from the test side is
/// the same path a game takes, so this is the real check rather than a unit
/// test of the scaling.
#[test]
fn rumble_a_game_asks_for_reaches_the_viewer() {
    let _gate = exclusive();
    let before = plugged();
    let rumbles: Arc<Mutex<Vec<(u8, u16, u16)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink_rumble = Arc::clone(&rumbles);
    let mut sink = WindowsGamepads.open(Arc::new(move |slot, low, high| {
        if let Ok(mut queue) = sink_rumble.lock() {
            queue.push((slot, low, high));
        }
    }));
    assert!(sink.attach(0, PadKind::Xbox, "oyna rumble pad"), "attach");
    wait_for("the virtual pad to appear in XInput", || {
        plugged().len() > before.len()
    });
    let index = *plugged()
        .iter()
        .find(|index| !before.contains(index))
        .expect("a new pad index");

    // The left motor harder than the right, so the test can tell them apart.
    let vibration = XINPUT_VIBRATION {
        wLeftMotorSpeed: 40_000,
        wRightMotorSpeed: 20_000,
    };
    // SAFETY: `XInputSetState` reads one `XINPUT_VIBRATION` this frame owns and
    // writes nothing.
    let result = unsafe { XInputSetState(index, &raw const vibration) };
    assert_eq!(result, 0, "XInputSetState");

    wait_for("the rumble to reach the viewer", || {
        rumbles
            .lock()
            .is_ok_and(|queue| queue.iter().any(|(_, low, high)| *low > 0 && *high > 0))
    });
    let (slot, low, high) = rumbles
        .lock()
        .expect("lock")
        .iter()
        .copied()
        .find(|(_, low, high)| *low > 0 && *high > 0)
        .expect("a rumble report");
    assert_eq!(slot, 0, "the rumble names the slot that owns the pad");
    assert!(
        low > high,
        "the left motor was the harder one: low={low} high={high}"
    );

    // Stopping is a report too, so a viewer is never left buzzing.
    let stop = XINPUT_VIBRATION {
        wLeftMotorSpeed: 0,
        wRightMotorSpeed: 0,
    };
    // SAFETY: as above.
    let _ = unsafe { XInputSetState(index, &raw const stop) };
    sink.detach(0);
    wait_for("the virtual pad to unplug", || {
        xinput_buttons(index).is_none()
    });
}

#[test]
fn detaching_twice_is_harmless() {
    let _gate = exclusive();
    let mut sink = WindowsGamepads.open(Arc::new(|_, _, _| {}));
    assert!(sink.attach(0, PadKind::Xbox, "oyna test pad"));
    sink.detach(0);
    // The engine may detach on session end after a keep-alive timeout already
    // did; a second detach must not panic or unplug someone else's pad.
    sink.detach(0);
    sink.update(0, &state(PAD_A));
}
