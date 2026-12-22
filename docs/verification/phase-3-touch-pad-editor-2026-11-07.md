# Phase 3 on-screen gamepad editor: 06-M4

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M4 — "Editor on both". A person can now move, resize, hide
and reset the on-screen gamepad's controls on Android and on iPad/iPhone, and
the arrangement is remembered per orientation.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1071 tests, 0 failures (7 of them new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./android-client/build-native.sh` | Mac mini | three `.so` per ABI, both Kotlin bindings generated |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 116 tests, 0 failures (16 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 28 tests, 0 failures (8 of them new) |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `bash macos-host/build.sh` | Mac mini | Swift bindings regenerated, host builds |
| `swift build` + `swift test` | Mac mini | 124 tests (71 swift-testing + 53 XCTest), 0 failures (16 new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 980 tests, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`aa4005dc`.

**Not verified: the plan's check, "layout survives app restart, per
orientation".** The store round trip is tested (below), but a restart is a
device pass. Also owed: arranging the pad by hand on the phone and the iPad,
and the editor's look at 150 % with the larger-controls preset on.

## What the tests actually pin

`TouchPadEditorTest.kt` (JVM), sixteen new tests:

| Test | What it proves |
|---|---|
| `aDragMovesTheControlByTheDragNotToTheFinger` | the grip is kept, so a button does not jump under the thumb |
| `aDragWithoutAGrabDoesNothing` | a stray move is not a drag |
| `releasingLetsGoOfTheControl` | a lifted finger stops moving things |
| `theSelectedControlsEyeWinsOverItsBody` | the badge is reachable |
| `anUnselectedControlHasNoEyeToHit` | only one badge exists at a time |
| `theBodyIsHitAwayFromTheEye` | the badge does not swallow the control |
| `aHiddenControlIsStillHittable` | a ghost is how a hidden control comes back |
| `aPointOnNothingIsNoHit` | the editor does not invent controls |
| `aTapSelectsTheControlItLandsOn` | a tap is a selection |
| `theEyeTogglesVisibility` | the eye hides and shows |
| `aPinchIsRelativeToTheSizeItStartedFrom` | pinching out and back returns the size it had |
| `aPinchWithoutAStartDoesNothing` | a one-finger move is not a pinch |
| `resetPutsTheArrangementBack` | reset is the defaults, and it clears the selection |
| `theEyeBadgeIsBigEnoughForAThumb` | 60 px across on a 1000 px screen |
| `theEyeBadgeSitsOutsideTheControlItHides` | the badge is not over the thing it hides |
| `theEyeBadgeStaysOnScreenForAControlInTheCorner` | a control at the edge still has a reachable badge |

`TouchPadEditorViewTest.kt` (instrumented, on the phone), eight new tests: the
same gestures driven as real `MotionEvent`s — a drag moving the A button by the
drag and storing the layout once, a two-finger pinch doubling its size, a tap on
the eye hiding it, reset restoring the defaults, an edit surviving the store
round trip, entering the editor releasing a held button, the editor sending no
button to the host, and leaving the editor keeping the accessibility tree.

`TouchPadEditorTests.swift` (XCTest), sixteen new tests: the same rules.

## What changed

- **`crates/viewer/src/touch_pad.rs`**: `TouchLayout::move_control`,
  `resize_control`, `set_visible` and `reset`.
- **`crates/viewer-ffi`**: the same four on `TouchLayoutHandle`.
- **`TouchPadEditor`** (Kotlin and Swift): the editor's model — selection, the
  grip, the eye's hit test, the pinch's factor.
- **`TouchLayoutEdits`** (Kotlin interface, Swift protocol): the five layout
  operations the editor needs, so the editor is testable without the native
  library. `TouchLayoutHandle` conforms in Swift; `HandleLayoutEdits` adapts it
  in Kotlin.
- **`TouchPadOverlay`** (both): edit mode — every control drawn, hidden ones as
  ghosts, the selected one ringed, its eye badge outside its top-right corner;
  a tap selects, a drag moves, a pinch resizes, the eye hides.
- **`MainActivity`**: an "Edit layout" toolbar button that becomes "Done
  editing", and a "Reset layout" button while editing.
- **`SessionView`**: the same two buttons in the capsule.
- **`ClientSession`**: `isEditingTouchPad`, `saveTouchLayout`,
  `resetTouchLayout`.
- Strings in all four locales on both platforms.

## Design notes worth keeping

- **Only the selected control has an eye badge.** A badge on every control is a
  badge on top of every other control: the defaults put the face buttons a
  thumb apart, and a badge big enough to hit is bigger than the gap. The first
  version put one on every control and the B button's badge made the A button's
  body unreachable.
- **The badge sits outside the control's corner, not on it.** A badge drawn over
  the body is a badge over the thing it hides.
- **The grip is kept.** The control moves by the drag, not to the finger, so a
  thumb that lands on the edge of a button does not jump it under itself.
- **A hidden control is drawn as a ghost in edit mode.** A control that is not
  on screen cannot be tapped, so hiding it would otherwise be one-way.
- **The pinch is relative to the size it started from**, so pinching out and
  back returns the size it had rather than compounding.
- **Reset keeps the orientation and the two mode choices.** A person who resets
  the arrangement has not asked to be turned back to a right stick.
- **The layout is stored once per gesture, not once per move.** A drag is one
  save.
- **Entering the editor releases the pad's pointers and sends the neutral
  reading.** A button released in the view but not on the host stays down there,
  and a game reads a stuck button as a held one. This was a real bug the
  instrumented test caught: `releaseAll` used to release locally only.
- **The editor sends nothing to the host.** Arranging the pad is not playing it.

## Owed

- Arranging the pad by hand on the phone and on the iPad.
- A layout surviving an app restart, per orientation, on both platforms.
- The editor at 150 % with the larger-controls preset on.
- The plan's "UI tests" as XCUITest on iOS: the gestures are covered by XCTest
  on the model and by instrumented tests on Android, but there is no XCUITest
  that taps the capsule's edit button.
