# 07 — Pointer lock and relative mouse everywhere

Decision G10 (all viewers). Spike G-S6 gates M2+. Dependencies: 03-M1..M3
(running-total `Relative` input over UDP).

## Goal

In games that use the mouse for aiming, every viewer captures the local mouse
and sends raw motion, so aiming feels like a local mouse: 1:1, no acceleration
added, no cursor hitting the window edge.

**User-visible outcome:** click into the game, the cursor disappears and the
mouse aims; a hint shows how to get the mouse back (Ctrl+Alt on Windows,
Ctrl+Option on Mac, Esc held 1 s on iPad/Android with a keyboard, or the
toolbar button).

**Non-goals:** absolute-to-relative tricks for games that read the cursor
position (they keep using absolute mode); mouse on phones without a mouse.

## Current state (verified)

- WinUI viewer: "Relative mouse (games)" toggle → `oyna_presenter_set_relative`
  (`crates/oyna-win-ffi/src/presenter.rs:587`); sends OYN1 type 4 action 4 over
  TCP. Tauri has the same toggle (bug fixes only).
- Windows host injects relative motion (`InputSink::relative_pointer`).
- Mac, iOS, Android viewers: no pointer lock.

## Design

### When to lock

- Game mode on (plan 02) + the person clicks into the video → lock. Desk mode
  never locks automatically.
- **Auto relative:** the host reports when the game hides the cursor and clips
  it (`GetCursorInfo` hidden + `GetClipCursor` smaller than the screen) via the
  existing `Cursor` update's visibility bit; in game mode the viewer then locks
  on the next click, and unlocks when the host cursor reappears. The manual
  toggle overrides.

### Viewers

| Viewer | Capture | Raw deltas | Release |
|---|---|---|---|
| Windows (WinUI) | existing `set_relative` → `ClipCursor` + hidden cursor | **Raw Input** (`RegisterRawInputDevices`, `WM_INPUT`) instead of `WM_MOUSEMOVE`, so Windows pointer acceleration never applies; high-rate mice coalesced to 1 ms | Ctrl+Alt, focus loss |
| Mac | `CGAssociateMouseAndMouseCursorPosition(false)` + `NSCursor.hide()` | `NSEvent.deltaX/Y` (unaccelerated per G-S6; else `GCMouse` deltas) | Ctrl+Option, Cmd+Tab, focus loss |
| iPad | `prefersPointerLocked = true` on the session view controller (full screen only) | `GCMouse.current.mouseInput.mouseMovedHandler` | Esc held 1 s, toolbar button; system unlocks when leaving full screen |
| Android | `View.requestPointerCapture()` | `onCapturedPointerEvent` with `AXIS_RELATIVE_X/Y` | Esc held 1 s, toolbar button, focus loss |

- All four feed `crates/viewer`'s running totals; the viewer sends `Relative`
  (UDP kind 4) when `udpInput` v2 is available, else OYN1 action 4 as today.
- **Sensitivity:** a multiplier (default 1.0) applied on the viewer to the
  integer totals with sub-pixel remainder carried, so slow motion is not lost.
- Wheel and side buttons (4/5) are sent while locked.

### Host

- `SendInput(MOUSEEVENTF_MOVE)` with deltas split to `i16` steps. G-S6 checks
  that Raw-Input games receive them 1:1 regardless of "Enhance pointer
  precision"; if not, the host temporarily turns off acceleration
  (`SPI_SETMOUSE`) for the session while in game mode and restores it after
  (logged, restored on crash by the next start).

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Running totals in `crates/viewer`; sensitivity + remainder | unit tests (remainder carry, wrap) | — |
| M2 | WinUI: Raw Input + UDP kind 4 | C# tests of the delta path with recorded `WM_INPUT` | 360° turn in a game: same distance as local mouse (±2 %) |
| M3 | Mac pointer lock | XCTest for state machine; manual | same check on Mac |
| M4 | iPad pointer lock | XCTest; manual (full screen + Stage Manager message) | same check on iPad with a BT mouse |
| M5 | Android pointer capture | Espresso for state machine | same check on phone with a BT mouse |
| M6 | Auto-relative from host cursor state | host unit test with fake cursor info | lock follows the game's menu/play transitions |

## Failure and recovery

- Lock denied by the OS (iPad not full screen, Android window not focused) →
  message with the reason; absolute mouse stays.
- Network loss while locked → totals catch up when packets flow again (no lost
  motion beyond what the person moved while frozen; capped to 2000 px per
  datagram to avoid a violent snap after a long freeze).
