# Phase 3 viewer mode switch on Android: 02-M3 (Android half)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Android viewer shows the Desk/Game/Auto switch, driven by the shared
rule table rather than a second copy of it. The Mac half of 02-M3 is open; the
WinUI and iOS halves landed earlier.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1058 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 58 tests, 0 failures (3 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | **10 tests, 0 failures** (3 of them new) |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `adb install` + launch | TFY-LX1 | installs, starts, no crash |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 968 tests, 0 failures |
| `dotnet build` | rig `win-pc`, `windows-app` | 0 warnings, 0 errors |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`5387ad2f`.

The plan's check for 02-M3 is "manual switch on each viewer", which needs a live
session against a host that advertises the capability and a person to press it.
That is owed.

## What the tests actually pin

`android-client/app/src/test/java/oyna/abugeek/mobile/SessionModeWireTest.kt`,
three JVM tests:

| Test | What it proves |
|---|---|
| `everyModeAndSourceRoundTrips` | all eight mode/source pairs survive the packing |
| `theModeIsTheLowByteAndTheSourceAbove` | the exact values the Rust `ModeCommand` and the iOS viewer write |
| `anUnknownModeOrSourceIsIgnoredRatherThanGuessedAt` | a value this build does not know is dropped, not guessed at |

`ViewerFfiTest.kt`, three new instrumented tests on the phone:

| Test | What it proves |
|---|---|
| `aManualChoicePinsTheModeAndAnAutomaticSourceIsIgnored` | a person's choice pins, and a pad attaching does not move it |
| `clearingThePinHandsTheModeBackToTheAutomaticSources` | Auto goes straight to game mode when a pad is attached |
| `leavingGameModeWaitsForBothSourcesToBeGone` | the ten-second rule, through the bindings |

The rule table itself is pinned in `crates/protocol` and `crates/viewer-ffi`;
this record does not duplicate it.

## What changed

- **`SessionModeWire.kt`** is new: the `SET_MODE` packing, in one place, with the
  same numbers the Rust and Swift ends use.
- **`StreamClient`** gained `HostFeatures.game` (from the `game` capability
  object), `sendMode`, and `onMode` for the host's confirmation. The reader now
  handles `TYPE_CONTROL` command 28.
- **`MainActivity`** gained the `ModePolicyHandle`, the toolbar button, the
  three-choice menu, the three-second chip and the one-second clock.
- **`ControllerInput`'s `onFirstPad`** is now wired to the
  `ControllerConnected` source, which is what 02-M4 built the hook for.
- Strings in all four locales.

## Design notes worth keeping

- **The viewer runs the same table as the host.** `ModePolicyHandle` is the
  shared `ModePolicy` across the FFI, so the pin, the automatic sources and the
  ten-second rule are one implementation. A Kotlin copy would be the second
  place the rule lives, and the one that would drift.
- **The viewer applies the host's confirmation, not its own request.** A
  `SET_MODE` the host sends is fed back into the table and the result is what
  the UI shows, so both ends switch on the same frame boundary.
- **The switch is hidden without the capability.** A command nothing would
  answer is worse than no command, so `sendMode` returns early and the button
  stays gone.
- **"Auto" is an action, not a third segment.** It is the absence of a pin, so
  it is a separate menu item rather than a state the segmented control could
  show.
- **The chip is the way back.** An automatic switch is never something that
  happened without an undo, so the chip is tappable and pins the other mode.
- **Entering game mode is immediate; leaving it waits.** Only leaving needs the
  clock, so a person who picks up a controller sees the switch at once.

## Still open

- **The Mac half of 02-M3**, which depends on a Mac viewer that does not exist
  in this repository.
- **The manual switch pass** on a live session.
- **02-M2's remainder**: the settings outside the encoder, and the 20× rig
  switch.
