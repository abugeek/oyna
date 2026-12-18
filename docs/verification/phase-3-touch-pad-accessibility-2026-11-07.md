# Phase 3 on-screen gamepad accessibility: 06-M6

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the plan's M6 — "Accessibility: VoiceOver/TalkBack labels,
larger-controls preset". Both halves are done on both platforms: the overlay is
now a tree of named controls instead of one anonymous view, and every control
can be drawn half again as big without moving it.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1064 tests, 0 failures (2 of them new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./android-client/build-native.sh` | Mac mini | three `.so` per ABI, both Kotlin bindings generated |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 100 tests, 0 failures (12 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | 20 tests, 0 failures (8 of them new) |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `bash macos-host/build.sh` | Mac mini | Swift bindings regenerated, host builds |
| `swift build` + `swift test` | Mac mini | 108 tests (71 swift-testing + 37 XCTest), 0 failures (13 new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 973 tests, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`a33d2825`.

**Not verified: the plan's check, "accessibility audits".** The audits are the
platform tools — TalkBack and VoiceOver walking the tree on a device, and
Accessibility Inspector on the simulator. What is verified here is the tree
itself: the instrumented tests ask the view for its node provider the way
TalkBack does and read back the names, the bounds and the click action. A
person with a screen reader still has to walk it.

## What the tests actually pin

`TouchPadAccessibilityTest.kt` (JVM), twelve new tests:

| Test | What it proves |
|---|---|
| `everyControlHasItsOwnName` | no control is announced as nothing, and no two share a name |
| `everyVisibleControlBecomesANode` | the tree covers the layout |
| `aHiddenControlIsNotAnnounced` | a control the person hid is not in the tree |
| `theLookAreaComesLast` | a swipe reaches the buttons before the region that contains them |
| `aNodeSitsWhereTheFingerWouldHit` | the node's rectangle is the one the finger hits |
| `theSmallestControlUnderAPointWins` | a button drawn over the look area is reachable |
| `aPointOnNothingIsNoNode` | the tree does not invent controls |
| `theLargerControlsPresetGrowsTheNodesToo` | the preset grows the tree with the drawing, and does not move it |
| `aViewWithNoSizeHasNoNodes` | a layout before the first measure is not a crash |
| `aScreenReaderPressHoldsTheButtonAndThenLetsItGo` | a press is a real down and up, not a no-op |
| `aPressOnAHiddenControlIsRefused` | a stale node cannot press something that is not there |
| `aPressDoesNotDisturbAFinger` | the screen reader's press is its own pointer |

`TouchPadAccessibilityTest.kt` (instrumented, on the phone), eight new tests:
the same tree read back through `ExploreByTouchHelper` — thirteen nodes for the
default landscape layout, named from the app's strings, the A button clickable
and the left stick not, the A button's bounds on the right of the screen, the
150 % preset widening them, the hidden Guide button and look area absent, and a
click on the A button arriving as a press and then a release.

`TouchPadAccessibilityTests.swift` (XCTest), thirteen new tests: the same
rules, plus `theOrderCoversEveryControl` — a control added to the Rust enum
without a place in the order would have no id and no name.

## What changed

- **`crates/viewer/src/touch_pad.rs`**: `TouchPlacement::drawn_size` applies
  `scale_percent`; `rect()` uses it; `normalise()` clamps with the drawn size
  and centres a control bigger than the safe area; `TouchLayout::set_scale`.
- **`crates/viewer-ffi`**: `TouchLayoutHandle::set_scale(percent)`.
- **`TouchPadState`** (Kotlin and Swift) gained `press`/`releasePress`: a press
  from the accessibility tree is a real pointer, negative so it cannot collide
  with a finger, held until the caller releases it.
- **`TouchPadAccessibility`** (Kotlin and Swift): the tree — one node per
  visible control, with the control's name and its rectangle, the look area
  last, the smallest control winning a hit.
- **`TouchPadOverlay`** (Kotlin): an `ExploreByTouchHelper` with a virtual view
  per control; a click on a digital control is a press and a release 60 ms
  apart.
- **`TouchPadOverlay`** (Swift): `accessibilityElements` of
  `UIAccessibilityElement`s, `.button` for the digital controls, activation
  wired to the same press.
- **`touchRect`** is now one shared function per platform, used by both the
  finger's hit test and the tree, so the two cannot drift.
- A "Larger controls" row in Settings on both platforms, with strings in all
  four locales, and fifteen control names in all four locales.

## Design notes worth keeping

- **The larger-controls preset is one number on the layout, not a second
  layout.** A person who needs bigger targets should not lose the arrangement
  they made. `set_scale` scales every control and then re-normalises, so a
  control dragged to the edge at 100 % is pulled back inside the safe area
  rather than hanging half off the screen.
- **A control bigger than the safe area is centred, not clamped.** The first
  version clamped with an inverted range and panicked; the LookArea at 150 %
  is wider than the right half it is allowed to occupy.
- **The size unit is the shorter side**, so a control with equal width and
  height is a circle on any screen. This is stated on `TouchPlacement` and is
  the reason the sticks are not ellipses on a 20:9 phone.
- **A stick, the D-pad and the look area are announced but not clickable.** A
  click on an analog control would be a deflection the person did not make.
  Pretending otherwise would be worse than saying nothing.
- **The look area is last in reading order.** It is a region, not a button, and
  it covers the right half; a swipe must reach the buttons inside it first.
- **A press is a down and a posted up, not a tap.** A down and an up in the
  same millisecond is a press no game reads. The release goes through the main
  looper rather than the view's own handler, because a view that is not
  attached yet queues its posts until it is.
- **The overlay only rebuilds its tree when the layout actually changed.** It
  compares the layout's JSON, so a SwiftUI re-render does not throw away the
  fingers that are down.
- **`AccessibilityNodeProviderCompat.createAccessibilityNodeInfo` returns null
  on androidx.core 1.19.** The instrumented tests use the framework provider,
  which is what an accessibility service calls anyway.
- **`setBoundsInParent` is deprecated but is still the contract** of
  `onPopulateNodeForVirtualView`; the suppression says so.

## Owed

- TalkBack walking the tree on the phone, and VoiceOver on the iPad, by hand.
- Accessibility Inspector on the simulator.
- The larger-controls preset by eye: 150 % on a phone in landscape, and the
  editor's pinch (06-M4) sharing the same number.
