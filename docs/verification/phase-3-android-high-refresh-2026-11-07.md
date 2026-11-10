# Phase 3 Android high refresh: 08-M5

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M5 — "Android 120 Hz". The frame-rate choices and the mode
the panel is asked for are now one tested rule instead of arithmetic inline in
the activity, and the window asks for the highest mode at the picture's own
size, which it did not before.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 129 tests, 0 failures (13 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 28 tests, 0 failures |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `cargo fmt --all -- --check` | Mac mini | clean (no Rust changed) |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1071 tests, 0 failures (no Rust changed) |

**Not verified: the plan's rig check, "phone and panel at their max: same
check".** That is a device pass: a 120 Hz phone streaming at 120 fps, with the
present-gap p99 measured. The TFY-LX1 is a 60 Hz phone, so it cannot show the
difference; the check needs a high-refresh device.

## What the tests actually pin

`DisplayRefreshTest.kt`, thirteen new JVM tests:

| Test | What it proves |
|---|---|
| `aSixtyHertzPhoneIsOfferedThirtyAndSixty` | a 60 Hz phone is not offered 120 |
| `aNinetyHertzPhoneIsOfferedNinety` | a 90 Hz phone gets 90 |
| `aHighRefreshPhoneIsOfferedItsOwnRateNotAFixedCeiling` | a 144 Hz phone gets 144, not a fixed 120 |
| `aRateAboveThePanelIsNotOffered` | the panel is the bound, not the quality |
| `theChoicesAreDistinctAndSorted` | the picker has no duplicates |
| `theModeAtThePicturesSizeWins` | a mode at another size would make the compositor scale every frame |
| `theHighestRateAtThatSizeWins` | 120 over 90 over 60 |
| `aModeBelowTheStreamRateIsNotChosenWhenOneAboveExists` | 120 fps picks the 120 mode |
| `whenEveryModeIsBelowTheStreamRateTheHighestIsStillChosen` | a 90 Hz panel showing 120 fps still runs at 90 |
| `aSizeNoModeMatchesFallsBackToTheHighestRate` | a scaled picture at the right rate beats a sharp one at half of it |
| `noModesIsNoChoice` | a device that reports nothing is not a crash |
| `theCadenceIsTheStreamRateCappedByThePanel` | the vote is one the system can honour |
| `aNonsensePanelRateIsClamped` | a ROM reporting 0 Hz does not produce a 0 Hz vote |

## What changed

- **`DisplayRefresh`** (new): `rates`, `bestMode`, `cadence` — the three
  decisions, with no Android in them.
- **`MainActivity`**: `displayFrameRates` is now `DisplayRefresh.rates`;
  `applySurfaceCadence` votes `DisplayRefresh.cadence` instead of the raw
  stream rate; a new `applyPreferredMode` sets
  `WindowManager.LayoutParams.preferredDisplayModeId` to the highest mode at
  the picture's size.

## Design notes worth keeping

- **The panel is the bound, not the quality.** Asking a 60 Hz panel for 120 is
  a vote the system cannot honour, and some ROMs answer it by dropping the
  surface. `cadence` clamps to the panel.
- **The mode is chosen at the picture's own size.** A mode at another size makes
  the compositor scale every frame, which costs more than the rate gains.
- **A 60 fps stream on a 120 Hz panel still asks for 120.** Two presents per
  frame is no judder; asking for 60 would halve the panel's own smoothness for
  the UI around the picture.
- **`preferredDisplayModeId` is set only when it changes.** Re-setting window
  attributes on every frame-rate change would re-layout the window.

## Owed

- A 120 Hz phone streaming at 120 fps, with the present-gap p99 measured.
- The same on a 144 Hz phone, to confirm the picker offers 144.
- `MediaCodec`'s `KEY_OPERATING_RATE` is already set from the stream's fps in
  `VideoDecoder`; a device pass should confirm the decoder does not fall back to
  a lower operating rate at 120 fps.
