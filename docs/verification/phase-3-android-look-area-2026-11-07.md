# Phase 3 look area and touch rumble on Android: 06-M5 (Android half)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the look area's two jobs — a right stick, or relative mouse for a
mouse-look game — and rumble reaching the phone's own vibrator. The iOS half of
06-M5 is open with the rest of 06-M3.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1059 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./android-client/build-native.sh` | Mac mini | three `.so` per ABI, both Kotlin bindings generated |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 77 tests, 0 failures (4 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 12 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `adb install` + launch | TFY-LX1 | installs, starts, no crash |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 971 tests, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`9c40f632`.

**Not verified: the plan's check, "FPS title playable with touch only".** That
needs a live session, a host, and a game. The look area's output — which is the
part the plan asks to unit-test — is covered below.

## What the tests actually pin

`TouchPadStateTest.kt`, four new JVM tests:

| Test | What it proves |
|---|---|
| `theLookAreaReportsItsTravelInRelativeMouseMode` | the delta, and that reading it clears it |
| `theLookAreaAccumulatesAcrossEvents` | a fast flick arrives as several events and the total is what moves the pointer |
| `theLookAreaReportsNothingInRightStickMode` | the two jobs do not both fire |
| `liftingTheLookAreaStopsTheTravel` | a new press starts from where the thumb lands |

## What changed

- **`TouchPadState`** gained `takeLookDelta`: a running total of the look area's
  travel in relative-mouse mode, cleared on read.
- **`TouchPadOverlay`** gained `onLook`, called with that delta.
- **`MainActivity`** turns the delta into `sendRelative`, the same path the mouse
  uses, and sends a neutral snapshot before the detach when the app goes away.
- **`ControllerInput`** drives the phone's own vibrator for the on-screen pad's
  rumble, which it previously dropped because the touch pad has no device id.
- **`TouchLayoutHandle`** gained `set_left_stick` and `set_right_side`, so the
  right half's job is part of the layout rather than a setting beside it.
- A "Right side of the gamepad" row in Settings, with strings in all four
  locales.

## Design notes worth keeping

- **The look area's travel is a running total, not a per-event delta.** A frame
  that arrives late must still move the pointer by everything the thumb did, or
  a fast flick would lose part of its travel. This is the same reasoning as the
  pointer totals in `crates/viewer` (plan 07 M1), in miniature.
- **Reading the delta clears it.** A caller that polls twice must not move the
  pointer twice for one drag.
- **The two jobs are exclusive.** In right-stick mode the look area feeds the
  stick and reports no delta; in relative-mouse mode it reports the delta and
  leaves the stick at zero. A caller that read both would move the pointer and
  the view at once.
- **The touch pad's rumble goes to the phone.** It has no `InputDevice`, so the
  device-id lookup found nothing and the level was dropped. A person playing
  with touch only now feels the hit.
- **A press held when the app goes away is released.** `stopSession` sends a
  neutral snapshot before the detach, so the host sees the release even if the
  detach frame is the one that is lost.

## Still open

- **The FPS-title pass**, which needs a live session and a game.
- **06-M3 (iOS overlay), 06-M4 (editor), 06-M6 (accessibility).**
- **The look area's sensitivity.** It is one pixel of travel per pixel of
  pointer motion; a setting for it belongs with the editor (06-M4) or with the
  pointer sensitivity work in plan 07.
