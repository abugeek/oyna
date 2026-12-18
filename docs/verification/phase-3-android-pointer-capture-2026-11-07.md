# Phase 3 pointer capture on Android: 07-M5

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Android viewer takes the pointer in game mode, so a mouse's motion
aims instead of stopping at the window edge. The Mac (07-M3), iPad (07-M4) and
auto-relative (07-M6) halves are open.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1059 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 88 tests, 0 failures (11 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 12 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `adb install` + launch | TFY-LX1 | installs, starts, no crash |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 971 tests, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`9c40f632`.

**Not verified: the plan's check, "the same 360° turn on the phone with a
Bluetooth mouse".** No mouse was paired with the phone during this session, so
the capture path has not been exercised against real hardware. The state machine
— which is what the plan asks to test — is covered below.

## What the tests actually pin

`PointerCaptureTest.kt`, eleven JVM tests:

| Test | What it proves |
|---|---|
| `aRequestIsNotRepeatedWhileItIsInFlight` | the window answers once; a second request would race the first |
| `aGrantedRequestIsCaptured` | the captured state, and that a second grant is not a change |
| `aRefusalIsRememberedAndNotRetried` | the reason is kept, and the same refusal is not shown twice |
| `aRefusalCanBeAskedAgain` | a person who focuses the window and tries again can |
| `releasingFromIdleIsNotAChange` | a release with nothing to release does not overwrite the last reason |
| `releasingFromCapturedRecordsWhy` | the reason survives for the message |
| `losingFocusAlwaysReleases` | a capture never outlives focus |
| `escapeMustBeHeldBeforeItTakesThePointerBack` | a tap does not release; a one-second hold does |
| `aTapOfEscapeDoesNotTakeThePointerBack` | the next press starts its own hold |
| `escapeDoesNothingWhenThePointerIsNotCaptured` | Escape reaches the game when nothing is captured |
| `releasingClearsAHeldEscape` | a release mid-hold does not leave the timer running |

## What changed

- **`PointerCapture.kt`** is new: the state machine, the refusal reason and the
  Escape hold, with no Android in it.
- **`MainActivity`** asks the surface for the pointer, reads the captured
  deltas from `AXIS_RELATIVE_X`/`AXIS_RELATIVE_Y`, and releases on the toolbar
  button, on Escape held for a second, and on focus loss.
- A "🖱" toolbar button, shown only when a mouse is attached, with strings in
  all four locales.

## Design notes worth keeping

- **Escape is held, not tapped.** A game uses Escape for its own menus, so a tap
  must reach the game and only a deliberate hold takes the pointer back. The
  threshold is one second, which is the plan's number.
- **A refusal is not retried automatically.** The plan asks for a message with
  the reason and the absolute mouse left in place; a viewer that kept asking
  would fight the person using the desktop.
- **The same refusal twice is not a change.** One failed request shows one
  message, not one per frame.
- **Focus loss always releases.** A capture that outlived focus would keep the
  pointer away from whatever the person switched to.
- **Game mode plus a click into the picture is the cue.** A person who clicks
  into a game is about to aim, and a cursor that stops at the window edge is not
  aiming. Desk mode never takes the pointer.
- **The button is hidden without a mouse.** A control that would do nothing is
  worse than no control.
- **The deltas are the mouse's own.** `AXIS_RELATIVE_X`/`Y` on a captured
  pointer are unaccelerated, which is what makes aiming 1:1.

## Still open

- **The Bluetooth-mouse pass.** A 360° turn in a game on the phone, compared
  with a local mouse.
- **07-M3 (Mac), 07-M4 (iPad), 07-M6 (auto-relative from the host's cursor
  state).** 07-M6 is the one that would make the lock follow a game's own
  menu/play transitions rather than needing a click.
- **The UDP input path.** The captured deltas go out as OYN1 action 4 over TCP,
  which is what the Android viewer has; the running-total `Relative` over UDP
  (kind 4) is the WinUI path.
