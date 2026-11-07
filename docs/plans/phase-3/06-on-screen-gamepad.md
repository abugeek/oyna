# 06 — On-screen gamepad with editor

Decision G8 (fixed Xbox layout + simple editor). Dependencies: 05-M1 (shared
mapping, the touch pad is just another pad of kind `touch`).

## Goal

On Android and iPad/iPhone with no controller, an on-screen Xbox gamepad lets
someone play, and they can move, resize and hide its controls.

**User-visible outcome:** in game mode on a touch device with no physical pad,
a translucent gamepad appears over the picture; long-press the "Edit" button to
drag controls around and resize them; the layout is remembered for that PC.

**Non-goals:** keyboard/mouse mapping buttons, shareable profiles, per-game
layouts (G8); desktop viewers.

## Design

### Layout

- Controls: left stick, right stick (or a "touch look" area, see below), D-pad,
  A/B/X/Y, LB/RB, LT/RT (analog by press depth where `pressure` is available,
  else digital), View/Menu, L3/R3 (double-tap a stick), Guide (hidden by default).
- **Floating sticks:** the left stick appears where the thumb lands in the left
  third of the screen (option: fixed).
- **Right side "look" area** option: drag anywhere on the right half for right
  stick (default) or for relative mouse (plan 07 totals), for mouse-look games.
- Translucent (opacity setting 20–80 %), drawn in a separate overlay layer above
  the video surface — never composited into the video path (R1). Hidden
  automatically when a physical pad attaches; reappears when it detaches.
- Haptics on press (`UIImpactFeedbackGenerator` / `performHapticFeedback`) and
  rumble routed to the device's own vibrator (`CHHapticEngine` /
  `VibratorManager`) when the touch pad receives `Rumble`.

### Multi-touch

- Each control owns the pointer that started on it until it lifts, so stick +
  button + trigger at once works. Up to 10 pointers.
- Sticks: radial deadzone from the shared mapper, output at the screen's touch
  rate (120 Hz on ProMotion / high-rate Android), coalesced to 1 ms.

### Editor

- "Edit layout" from the session menu: controls get handles; drag to move,
  pinch to resize (50–200 %), tap the eye to hide; "Reset" restores defaults.
- Layouts are normalised (fractions of the safe area) and saved per host device
  id and per orientation in app storage (`UserDefaults` / `DataStore`), not in
  the trust store.
- One shared layout description (JSON schema in `crates/viewer/src/touch_pad.rs`
  with defaults and validation) so both apps load the same defaults.

### Platforms

| | Rendering | Input |
|---|---|---|
| iPad/iPhone | SwiftUI overlay above the Metal view (plan 09), `allowsHitTesting` per control | `UITouch` per control; `GCVirtualController` evaluated but not used (no editor, limited styling) |
| Android | Custom `View` drawn with `Canvas` above the `SurfaceView` | `MotionEvent` pointer ids per control |

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Layout schema, defaults, validation in Rust + FFI | schema tests, normalisation tests | — |
| M2 | Android overlay + multi-touch + pad kind `touch` | JVM tests of the per-control pointer ownership; screenshot test | play a racing and a platform game on the phone |
| M3 | iOS/iPadOS overlay | XCTest + XCUITest (tap A, drag stick) | same games on iPad |
| M4 | Editor on both | UI tests for move/resize/hide/reset; persistence test | layout survives app restart, per orientation |
| M5 | Look area (right stick / relative mouse) and haptics/rumble | unit tests for look-area output | FPS title playable with touch only |
| M6 | Accessibility: VoiceOver/TalkBack labels, larger-controls preset | accessibility audits | — |

## Failure and recovery

- Host without `gamepad` → the overlay is not offered; touch controls the
  pointer as in desk mode.
- App backgrounded mid-press → all touch controls release and send a neutral
  snapshot before detaching.
