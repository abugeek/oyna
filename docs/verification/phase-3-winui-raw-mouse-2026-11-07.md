# Phase 3 WinUI raw mouse capture: 07-M2

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: pointer-locked aiming in the Windows viewer. Click into the picture in
game mode and the cursor is captured and hidden; the mouse then aims the game
1:1, with no pointer acceleration added and no cursor hitting the window edge.
Ctrl+Alt gives the mouse back.

## Commits

| Commit | Milestones |
|---|---|
| `e21f916b` | 07-M2 |
| `060644f1` | 07-M2 fix: the carry counts as pending |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj` | rig (`win-pc`, Windows 11, RTX 5070) | succeeded, 0 warnings, 0 errors |
| `dotnet test Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj` | rig | 13 tests, 0 failures |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini (macOS 27.2, arm64) | 64 test binaries, 1010 tests, 0 failures |
| `cargo fmt --all -- --check` | Mac mini | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this branch;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

The plan's rig check ("360° turn in a game: same distance as local mouse ±2 %")
is still open: it needs a person at the machine with a game running. What is
verified here is that the delta path is arithmetically right, that the shell
compiles, and that the ABI it calls is the one the DLL exports.

## What the tests pin

`windows-app/Oyna.WinUI.Tests/RawMouseTests.cs`, seven tests. `RawMouse` holds
the arithmetic and no Windows types, so these run on any machine.

| Test | What it proves |
|---|---|
| `Reports_accumulate_until_a_flush_takes_them` | several `WM_INPUT` reports become one delta |
| `An_empty_accumulator_hands_out_nothing` | a flush with no motion sends nothing, rather than a zero datagram |
| `A_flush_is_capped_and_the_rest_is_carried` | 5000 counts leave as 2000 + 2000 + 1000 |
| `A_negative_flush_is_capped_the_same_way` | the cap is symmetric |
| `Clear_drops_the_carry_too` | releasing the capture does not leak motion into the next one |
| `A_recorded_flick_arrives_whole` | forty reports of three counts arrive as one datagram of 120 — the cap must not split ordinary motion |
| `A_frozen_network_does_not_lose_the_motion` | 7000 counts still total 7000, spread over several datagrams |

The first rig run failed three of these: `HasPending` looked only at the new
reports, so a flush that hit the cap left the remainder invisible and the rest
of a long flick was dropped. `060644f1` is that fix.

## Design notes worth keeping

- **Raw input, not `WM_MOUSEMOVE`.** Windows applies pointer acceleration to
  `WM_MOUSEMOVE` and to `GetCursorPos`, but not to `WM_INPUT`: raw reports are
  the device's own counts. That is the whole reason this file exists rather
  than reusing the presenter's `WM_MOUSEMOVE` recentring, which is what the
  Tauri shell still does.
- **`SetWindowLongPtr`, not `SetWindowSubclass`.** The latter only exists in
  comctl32 v6, which this app's manifest does not request. A missing entry
  point would be a crash on the first click rather than a missing feature, so
  the plain user32 subclass is the safer of the two.
- **The cursor is hidden in `WM_SETCURSOR`, not with `ShowCursor`.** `ShowCursor`
  is a process-wide counter; a counter that gets out of step leaves the person
  with no cursor anywhere, including in other applications.
- **The clip is released on focus loss and on close.** `ClipCursor` is a
  desktop-wide setting, so a cursor trapped in a window the person has left is
  the worst failure this feature can have. `WM_KILLFOCUS` and `WM_ACTIVATEAPP`
  both release it.
- **The DLL owns the sensitivity and the running total.** `RawMouse` only adds
  up and hands over; scaling here as well would apply the multiplier twice.
- **A click both captures and acts.** Swallowing the first click is what a
  browser does for pointer lock, but a person aiming at a game does not expect
  their first shot to be eaten by the capture.
- **Game mode only, plus a manual override.** A desk session is a desktop, and
  a desktop whose cursor vanishes on every click is unusable. The top-bar
  button captures in either mode, which is also the only way to capture in desk
  mode.
- **Buttons and wheel go through the relative path while captured.** An
  absolute event would move the game's cursor to wherever the clipped cursor
  happens to sit.

## Still open

- The plan's rig check: a 360° turn in a game, compared with the local mouse.
- 07-M3 (Mac), 07-M4 (iPad) and 07-M5 (Android), which need the same capture in
  `apple-client-core` and the Android shell.
- 07-M6 (auto-relative from the host's cursor state), which needs the host to
  report the game hiding and clipping the cursor.
- The Tauri shell still uses the accelerated `WM_MOUSEMOVE` path; it is
  bug-fix-only, so it is not being moved to raw input.
