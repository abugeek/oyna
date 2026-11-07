# 05 — Physical controllers on every viewer

Decisions: G2 (all viewers), G4 (rumble, 4 pads, gyro), G5 (gyro on the viewer).
Dependencies: 03-M3/M5 (viewer wire + FFI), 04-M2 (host injection for testing).

## Goal

Any Xbox, PlayStation, Switch Pro or generic controller connected to a viewer
drives the PC as an Xbox pad, with rumble and optional gyro aiming.

**User-visible outcome:** pair a controller with the iPad (or plug it into the
Mac/PC, or connect it to the Android phone), and it works in the game; it
rumbles; holding a trigger-modifier tilts to aim if gyro aiming is on.

**Non-goals:** remapping UI beyond button swap (A/B for Nintendo layouts) and
gyro settings; controller-to-mouse "desktop mode" (Android's current behaviour
moves behind a setting, see below).

## Current state (verified)

- Mac, iOS, WinUI: no controller code.
- Android: `MainActivity.kt` reads `AXIS_X/AXIS_Y` and pad buttons and sends
  **relative mouse** (`sendRelative`) and clicks — a desktop-navigation mode, not
  a gamepad.

## Design

### Shared mapping (one table, three languages)

- `crates/viewer/src/gamepad.rs` holds the canonical mapping rules: deadzone
  (radial, 8 %), trigger threshold, Nintendo A/B swap, Guide/Share, and the gyro
  mapper (below), exposed through FFI so Swift, Kotlin and C# do not each
  reimplement it. Platform code only reads raw values and calls
  `pad_update(raw)`; Rust produces the wire snapshot.
- Golden tests: the same raw inputs → the same snapshots on all platforms
  (vectors in `crates/viewer/tests/gamepad_vectors.json`, run by Swift/Kotlin
  unit tests too).

### Gyro aiming (G5)

- Source: the controller's gyro where the API exposes it (`GCMotion` on Apple
  for DualShock/DualSense/Switch Pro; Android `InputDevice` sensors on API 31+
  where available), else the phone/iPad's own gyro (`CMMotionManager`,
  `SensorManager` game rotation vector) when the device is held.
- Output: **right stick** (default; works in every game) or **relative mouse**
  (better for mouse-and-pad games). Sensitivity, invert Y, and "only while
  holding LT/L1" (ratcheting). Calibrated on attach (1 s still).
- Done on the viewer at the controller's report rate; merged into the snapshot
  before sending.

### Platforms

| Viewer | API | Rumble | Notes |
|---|---|---|---|
| Windows (WinUI) | `Windows.Gaming.Input` (`Gamepad` + `RawGameController` for non-Xbox) in C#; events forwarded via new `oyna-win-ffi` calls | `Gamepad.Vibration` | Only while the session window has focus; GameInput API evaluated as a later swap |
| Mac | `GameController` (`GCController.controllers()`, notifications, `GCExtendedGamepad`) | `GCDeviceHaptics` (`CHHapticEngine` per locality) | `GCController.shouldMonitorBackgroundEvents` off: input only while the session window is key |
| iPad / iPhone | `GameController` (same Swift code, in `apple-client-core`) | `GCDeviceHaptics` | Disable system gestures conflicting with Home/Share (`preferredScreenEdgesDeferringSystemGestures`) |
| Android | `InputDevice.SOURCE_GAMEPAD` / `SOURCE_JOYSTICK`, `onGenericMotionEvent`, `onKeyDown` | `InputDevice.getVibratorManager()` (API 31+), else `getVibrator()` | Existing pad-as-mouse behaviour moves to a "Use controller as mouse" setting (desk mode only) |

- **Multiple pads:** each physical pad gets a viewer-local `pad` id; the
  host's `PAD_ASSIGN` slot is shown as "Player 2" in a small toast and, where
  the API allows, on the controller's player LEDs (`GCController.playerIndex`,
  Android has none).
- **Hot-plug:** attach/detach events map 1:1 to `PAD_ATTACH`/`PAD_DETACH`;
  background/foreground on mobile detaches and reattaches.
- **Game mode trigger:** first attach sends `SET_MODE` with source
  `ControllerConnected` (plan 02).

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `crates/viewer/src/gamepad.rs` mapping + gyro mapper + FFI; golden vectors | unit tests; vector tests | — |
| M2 | Mac + iPad/iPhone in `apple-client-core` (one Swift module) | XCTest with recorded `GCExtendedGamepad` values through the vectors | Xbox + DualSense on Mac and iPad: game input, rumble, 2 pads |
| M3 | Android | JVM tests on the vectors; Espresso for hot-plug UI | Xbox + PS pads on phone and panel; rumble; old mouse mode behind the setting |
| M4 | WinUI | C# unit tests on the vectors | Xbox + PS pads on the Windows viewer |
| M5 | Gyro aiming on all four (settings UI per platform) | gyro mapper tests (deadzone, ratchet, calibration) | aim in one FPS title with DualSense gyro and with iPad gyro |
| M6 | Controller latency recorded per viewer (13-M0 harness) | — | p95 ≤ 8 ms on 5 GHz (target) |

## Failure and recovery

- Host without `gamepad` capability or driver missing → "Controller not
  available on <PC>" once per session; input not sent.
- Slot refused (5th pad) → "All 4 controller slots are in use".
- Controller without rumble → viewer advertises `rumble: false` for that pad;
  host drops rumble for it.
