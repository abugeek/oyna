# Phase 3 on-screen gamepad on Android: 06-M2

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Android overlay, its multi-touch ownership, and the touch pad as a
pad of kind `touch`. The iOS overlay (06-M3), the editor (06-M4), the look area
as relative mouse (06-M5) and the accessibility pass (06-M6) are open.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1059 tests, 0 failures (1 new) |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./android-client/build-native.sh` | Mac mini | three `.so` per ABI, both Kotlin bindings generated |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 73 tests, 0 failures (15 of them new) |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | **12 tests, 0 failures** (2 of them new) |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing; none in the new code |
| `adb install` + launch | TFY-LX1 | installs, starts, no crash |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 968 tests, 0 failures |
| `dotnet build` | rig `win-pc`, `windows-app` | 0 warnings, 0 errors |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`5387ad2f`.

**Not verified: the plan's screenshot test and the two games.** Both need a live
session against a host and a person holding the phone. The pointer ownership —
which is the part a screenshot would not catch anyway — is covered by the JVM
tests below.

## What the tests actually pin

`android-client/app/src/test/java/oyna/abugeek/mobile/TouchPadStateTest.kt`,
fifteen JVM tests. They run on the JVM because the rule is not about Android: a
control owns the pointer that started on it until it lifts, and the reading
follows from that.

| Test | What it proves |
|---|---|
| `aPointerIsOwnedByTheControlItLandsOn` | the pointer's control and the button bit |
| `aPointerKeepsItsControlWhileItSlidesOff` | a thumb that rolls off a button is still pressing it |
| `aSecondPointerTakesADifferentControl` | stick and button at once |
| `aButtonOverTheLookAreaWins` | the smallest control wins, or the buttons would be unreachable |
| `theLookAreaOnlyTakesAPointerNothingElseWanted` | the look area is the fallback, not a wall |
| `theLookAreaFeedsTheRightStickUnlessTheRightSideIsRelativeMouse` | the look area's two jobs do not both fire |
| `aPointerThatLandsOnNothingIsNotClaimed` | the picture still gets its taps |
| `aStickReadsItsOffsetWithYUp` | screen Y down becomes stick Y up |
| `aStickIsClampedToTheUnitCircle` | a thumb past the edge is a direction, not a distance |
| `aFloatingStickStartsWhereTheThumbLands` | the floating stick's origin, and that it clears on lift |
| `theDpadIsEightWayWithADeadzone` | four directions, two diagonals, and a resting thumb |
| `liftingOneOfTwoPointersOnTheSameControlKeepsItHeld` | two thumbs on one button |
| `releaseAllDropsEveryPointer` | a session ending leaves nothing held |
| `aHiddenControlIsNotDrawnAndNotHit` | a hidden control is not a target |
| `theTriggersAndBumpersAreDigital` | the shoulder and trigger bits |

`ViewerFfiTest.kt`, two new instrumented tests on the phone:

| Test | What it proves |
|---|---|
| `theDefaultLayoutHitTestsWhereItDraws` | the Rust defaults and the Kotlin geometry agree, which is the join a screenshot would miss |
| `aLayoutSurvivesTheJsonRoundTrip` | a stored layout comes back the same |

`crates/viewer/src/touch_pad.rs`, one new Rust test:

| Test | What it proves |
|---|---|
| `no_two_visible_default_controls_overlap_on_a_phone` | no two visible controls overlap at 2400×1080 or 1080×2400 |

## The bug the overlay found

The default layout put the D-pad at `(0.14, 0.74)` and the left stick at
`(0.14, 0.78)`, and the face-button diamond at `(0.86, 0.815)` with the right
stick at `(0.86, 0.78)`. Both pairs overlapped: the D-pad was drawn on top of
the left stick and three of the four face buttons on top of the right one. A
thumb could not reach one without pressing the other.

It also turned out that sizing each axis separately — `width` of the screen and
`height` of the screen — draws the sticks as ellipses on a 20:9 phone, which is
not what the defaults describe. The size unit is now the **shorter** side, so a
control with equal width and height is a circle on any screen. That rule is
stated on `TouchPlacement` in `crates/viewer/src/touch_pad.rs`, where the schema
lives, and the Kotlin renderer follows it.

The defaults now stack the clusters: sticks in the bottom corners, the D-pad
above the left one, the face buttons in a diamond above the right one. The new
Rust test pins that no two visible controls overlap, so the next edit to the
defaults cannot reintroduce it.

## What changed

- **`TouchPadState.kt`** is new: the pointer ownership and the reading, with no
  Android in it.
- **`TouchPadOverlay.kt`** is new: the view that draws the controls and forwards
  touches. It is its own layer above the surface, never composited into the
  video path.
- **`TouchPadLayoutStore.kt`** is new: the stored layout per orientation, and
  the "On-screen gamepad" setting.
- **`ControllerInput`** gained `attachTouchPad` / `detachTouchPad` /
  `updateTouchPad`, so the on-screen pad is a pad like any other: the same
  mapper, the same scheduler, the same wire frames. It also gained
  `onPadsChanged`, which is what hides the overlay while a real pad is in hand.
- **`MainActivity`** creates the overlay, loads the layout, and shows it when no
  physical pad is attached.
- **`crates/viewer/src/touch_pad.rs`**: the size unit is the shorter side, the
  defaults no longer overlap, and a test pins it.
- Strings in all four locales.

## Design notes worth keeping

- **The on-screen pad is a pad, not a second input path.** It attaches with
  `PadKindFfi.TOUCH` and goes through `PadSessionHandle` like a physical one, so
  the deadzone, the wire format and the keep-alive are the same code. A separate
  path would be the fourth copy of the mapping.
- **The ownership rule is out of the view.** `TouchPadState` has no Android in
  it, which is what makes the plan's JVM check possible and what keeps the rule
  from being tangled with drawing.
- **The smallest control wins.** The look area is the whole right half, so a
  hit-test that took the first match would swallow every button on that side.
- **The look area is the fallback, not a wall.** It only takes a pointer nothing
  else wanted, which is what makes "drag anywhere on the right half to aim" work
  without making the buttons unreachable.
- **A pointer keeps its control when it slides off.** Releasing on a slide would
  drop a held button mid-jump.
- **The overlay is a separate layer.** The picture is decoded straight to the
  surface; drawing into it would cost a copy per frame.
- **It hides while a real pad is attached.** A person is never fighting two pads
  for the same stick.

## Still open

- **The screenshot test and the two games.** A racing and a platform game on the
  phone, which needs a live session.
- **06-M3 (iOS overlay), 06-M4 (editor), 06-M5 (look area as relative mouse,
  haptics), 06-M6 (accessibility).** The look area already reports which mode it
  is in; 06-M5 is what turns that into relative mouse motion.
- **The overlay's own rumble.** The touch pad receives `Rumble` like any other
  pad, but `ControllerInput.drive` looks the level up by device id and the touch
  pad has none, so it does not buzz the phone yet. That is 06-M5's haptics work.
