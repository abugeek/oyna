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
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};

/// How long a virtual pad may take to appear, change or vanish.
const SETTLE: Duration = Duration::from_secs(3);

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

#[test]
fn detaching_twice_is_harmless() {
    let mut sink = WindowsGamepads.open(Arc::new(|_, _, _| {}));
    assert!(sink.attach(0, PadKind::Xbox, "oyna test pad"));
    sink.detach(0);
    // The engine may detach on session end after a keep-alive timeout already
    // did; a second detach must not panic or unplug someone else's pad.
    sink.detach(0);
    sink.update(0, &state(PAD_A));
}
