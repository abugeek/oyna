# Phase 3 on-screen gamepad on iOS: 06-M3

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the iPad and iPhone overlay, its multi-touch ownership, and the touch pad
as a pad of kind `touch`. The editor (06-M4) and the accessibility pass (06-M6)
are open; the Android half landed earlier.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1062 tests, 0 failures |
| `swift build` | Mac mini, `apple-client-core` | succeeds |
| `swift test` | Mac mini, `apple-client-core` | 95 tests, 0 failures (19 of them new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

**Not verified: the plan's check, "the same games on the iPad".** That needs a
live session, a host, and a game. The pointer ownership — which is the part the
plan asks to unit-test — is covered below.

## What the tests actually pin

`apple-client-core/Tests/OynaStreamCoreTests/TouchPadStateTests.swift`,
nineteen XCTest cases. They run without a view because the rule is not about
SwiftUI: a control owns the pointer that started on it until it lifts.

| Test | What it proves |
|---|---|
| `testAPointerIsOwnedByTheControlItLandsOn` | the pointer's control and the button bit |
| `testAPointerKeepsItsControlWhileItSlidesOff` | a thumb that rolls off a button is still pressing it |
| `testASecondPointerTakesADifferentControl` | stick and button at once |
| `testAButtonOverTheLookAreaWins` | the smallest control wins, or the buttons would be unreachable |
| `testTheLookAreaOnlyTakesAPointerNothingElseWanted` | the look area is the fallback, not a wall |
| `testAPointerThatLandsOnNothingIsNotClaimed` | the picture still gets its taps |
| `testAStickReadsItsOffsetWithYUp` | screen Y down becomes stick Y up |
| `testAStickIsClampedToTheUnitCircle` | a thumb past the edge is a direction, not a distance |
| `testAFloatingStickStartsWhereTheThumbLands` | the floating stick's origin, and that it clears on lift |
| `testTheDpadIsEightWayWithADeadzone` | four directions, two diagonals, and a resting thumb |
| `testLiftingOneOfTwoPointersOnTheSameControlKeepsItHeld` | two thumbs on one button |
| `testReleaseAllDropsEveryPointer` | a session ending leaves nothing held |
| `testAHiddenControlIsNotDrawnAndNotHit` | a hidden control is not a target |
| `testTheTriggersAndBumpersAreDigital` | the shoulder and trigger bits |
| `testTheLookAreaReportsItsTravelInRelativeMouseMode` | the delta, and that reading it clears it |
| `testTheLookAreaAccumulatesAcrossEvents` | a fast flick arrives as several events and the total is what moves the pointer |
| `testTheLookAreaReportsNothingInRightStickMode` | the two jobs do not both fire |
| `testTheLookAreaFeedsTheRightStickUnlessTheRightSideIsRelativeMouse` | the look area's two jobs are exclusive |
| `testTheDefaultLayoutHitTestsWhereItDraws` | the Rust defaults and the Swift geometry agree |

## What changed

- **`TouchPadState.swift`** is new: the pointer ownership and the reading, with
  no SwiftUI in it. It is the same rule as the Kotlin one, and the same tests.
- **`TouchPadOverlay.swift`** is new: a `UIViewRepresentable` over a `UIView`
  that draws the controls and forwards `UITouch`. A `UIView` rather than SwiftUI
  gestures because each control must own the `UITouch` that started on it.
- **`ControllerInput`** gained `attachTouchPad` / `detachTouchPad` /
  `updateTouchPad` and `physicalCount`, so the on-screen pad is a pad like any
  other.
- **`ClientSession`** gained the layout, the attach/detach pair, and
  `lookMoved(dx:dy:)`.
- **`OYN1Packet.relative(dx:dy:buttons:)`** is new: the iOS viewer had no
  relative pointer packet, only absolute moves.
- **`SessionView`** shows the overlay when no physical pad is attached, and
  reloads the layout when the orientation changes.
- A "Controllers" section in Settings, with the on-screen gamepad toggle and the
  right-side picker.

## Design notes worth keeping

- **The on-screen pad is a pad, not a second input path.** It attaches with
  `PadKindFfi.touch` and goes through `PadSessionHandle` like a physical one, so
  the deadzone, the wire format and the keep-alive are the same code.
- **The ownership rule is out of the view.** `TouchPadState` has no SwiftUI in
  it, which is what makes the plan's XCTest check possible.
- **A `UIView`, not SwiftUI gestures.** A SwiftUI gesture does not carry the
  identity of the touch that started it, and "a stick, a button and a trigger at
  once" is the whole point of the overlay.
- **The look area sends a relative move, not an absolute one.** A mouse-look game
  reads the delta; an absolute position would fight the game's own cursor
  handling. The iOS viewer had no relative packet before this.
- **The size unit is the shorter side**, the same rule as Android and the same
  sentence on `TouchPlacement` in `crates/viewer/src/touch_pad.rs`.
- **It hides while a real pad is attached.** A person is never fighting two pads
  for the same stick.

## Still open

- **The iPad pass.** The same games on the iPad, which needs a live session.
- **06-M4 (editor), 06-M6 (accessibility).**
- **Haptics on the touch pad.** The overlay's rumble reaches the phone's
  vibrator on Android; on iOS the touch pad has no `GCController`, so
  `ControllerInput.drive` finds no haptics engine and the level is dropped. That
  is 06-M5's iOS half.
- **The look area's sensitivity.** It is one point of travel per point of
  pointer motion; a setting for it belongs with the editor (06-M4).
