# Phase 3 hardware pass: what to test, in order

Date: 2026-11-07. Branch: `phase-3-foundations` (head `b5d53169`).

Everything below is code that is written, tested on the JVM/XCTest and on the
rig, and **not yet exercised on real hardware**. Each item says what to do, what
should happen, and what would be a bug. Work down the list; the first four are
the ones that would block a release.

Devices: TFY-LX1 (Android 13, 60 Hz), iPad, Mac mini, rig `win-pc` (Windows 11,
RTX 5070).

---

## 1. The on-screen gamepad, played (06-M2, 06-M3, 06-M5)

**Do:** on the phone, with no controller connected, open a session to the rig in
game mode. Play a racing game and a platform game for a few minutes.

**Should:** a translucent gamepad appears over the picture. The left stick
floats to where your thumb lands. The right half is a right stick, or mouse look
if you set "Right side of the gamepad" to mouse look in Settings. Buttons press
with a haptic tick. Rumble in the game reaches the phone's vibrator.

**A bug would be:** a control that cannot be pressed because another is drawn on
top of it; a stick that reads as an ellipse; a button that stays down after you
lift your thumb; the pad appearing while a real controller is connected.

**Then:** the same on the iPad.

## 2. The editor (06-M4)

**Do:** in a session, tap the pencil in the toolbar (Android) or the capsule
(iOS). Drag the A button somewhere else. Pinch it bigger. Tap it to select it,
then tap the eye badge that appears at its top-right to hide it. Tap the ghost
to bring it back. Tap ↺ to reset. Leave the editor, close the app, reopen it,
start a session again.

**Should:** the button follows your thumb without jumping. The pinch resizes
only that button. The hidden button is drawn faintly in the editor and not at
all in play. Reset puts everything back. **The arrangement survives the
restart**, per orientation — rotate the phone and arrange it again, and both
arrangements are kept.

**A bug would be:** a button that jumps under your thumb when you grab it; the
eye badge being unreachable; hiding a control with no way to bring it back; the
layout not surviving a restart; the portrait layout overwriting the landscape
one.

## 3. Accessibility (06-M6)

**Do:** turn TalkBack on (Android) and VoiceOver on (iOS). Open a session with
the on-screen gamepad showing. Swipe through the controls.

**Should:** each control is announced by name — "Left stick", "A button",
"Directional pad", "Look area" — and the A button can be double-tapped to press
it, which the game sees as a real press and release. The sticks and the D-pad
are announced but not pressable, because a click on an analog control would be a
deflection you did not make.

**Then:** turn on "Larger controls" in Settings and check that every control is
half again as big and still inside the screen, including the look area.

**A bug would be:** a control announced as nothing; the A button not pressable;
a control drawn half off the screen at 150 %.

## 4. Pointer capture and mouse look (07-M5, 06-M5)

**Do:** pair a Bluetooth mouse with the phone. In a session, tap the pointer
button to capture. Move the mouse. Hold Escape for a second.

**Should:** the cursor stops at the window edge and the deltas are the mouse's
own. Escape releases the capture. With the on-screen gamepad's right side set to
mouse look, dragging on the right half aims the same way.

**A bug would be:** the cursor escaping the window; Escape not releasing; the
look area moving the pointer *and* the right stick at once.

## 5. High refresh (08-M5)

**Do:** on a 120 Hz or 144 Hz phone, open a session at 120 fps.

**Should:** the frame-rate picker offers the panel's own rate (120 or 144, not a
fixed 120 ceiling). The picture is smooth, with no judder from a 60 Hz mode.

**A bug would be:** the picker capping at 120 on a 144 Hz phone; judder that
goes away when you set 60 fps.

*The TFY-LX1 is 60 Hz, so this needs a different phone.*

## 6. Controllers (05-M2)

**Do:** connect an Xbox pad to the iPad and to the Mac. Play.

**Should:** the pad works, the on-screen gamepad hides while it is connected and
comes back when it goes, and rumble reaches the pad.

**A bug would be:** the on-screen pad staying up and fighting the real one; a
Switch pad's face buttons arriving in the wrong order (the adapter reports B and
the mapper swaps, so a Switch pad's bottom button should still be A).

## 7. Game mode's 20× switch (02-M2)

**Do:** on the rig, switch between desk and game mode twenty times in one
session, with a game running.

**Should:** the encoder reconfigures without an IDR each time, the picture does
not freeze, and the mode chip names the source.

**A bug would be:** a visible freeze or a keyframe flash on each switch; the
encoder falling back to a lower preset after a few switches.

## 8. The controller driver on a fresh user (04-M4)

**Do:** on the rig, as a user who has never installed ViGEmBus, open the app and
follow the install prompt.

**Should:** the prompt explains what is being installed and why, the installer
runs, and the pad works afterwards without a restart.

---

## What is already proven, so you do not need to re-check it

- 1071 Rust tests, 980 of them on the rig (Windows), 0 failures.
- 129 Android JVM tests and 28 instrumented tests on the TFY-LX1, 0 failures.
- 124 Swift tests (71 swift-testing + 53 XCTest), 0 failures.
- The iOS app builds for the simulator; the Android app builds and installs.
- `cargo clippy -D warnings` and `cargo fmt --check` clean on both machines.
- `npm run check:ipc` clean.
- Android lint: 9 errors, all pre-existing (6 UniFFI `Cleaner` NewApi, 3
  `MissingTranslation`), none in this phase's code.

## Still waiting on a decision

- **EV code-signing certificate** — blocks all of plan 11 (the Windows virtual
  display).
- **A Mac viewer, or drop the Mac rows** — 02-M3 Mac, 07-M3, 09-M2 and the Mac
  latency row in plan 13 all assume one exists.
