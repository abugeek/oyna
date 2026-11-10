# Phase 3 pointer sensitivity: 07-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the viewer half of plan 07 — the running totals (already merged as 03-M3)
plus the sensitivity multiplier and its sub-pixel remainder. The platform
pointer-lock capture (07-M2..M5) and the host's auto-relative source (07-M6) are
not part of this milestone.

## Commit

| Commit | Milestones |
|---|---|
| `2f90e0a6` | 07-M1 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 63 test binaries, 989 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The multiplier is arithmetic over `f32` and `i16`, so the workspace tests cover
it completely; the plan's rig check for 07-M1 is empty ("—"). The 360°-turn
checks belong to 07-M2..M5, which need a real pointer lock on each platform.

## What the tests actually pin

**The totals (`crates/viewer/src/input.rs`).**

| Test | What it proves |
|---|---|
| `a_sensitivity_scales_the_totals_and_carries_the_remainder` | at 0.5, two reports of one pixel are 0 px then 1 px; the remainder is per axis, so a diagonal does not borrow from the other axis |
| `a_sensitivity_above_one_multiplies_each_report` | at 2.5, a report of 4 is 10 and the totals follow |
| `a_sensitivity_is_clamped_and_a_nan_is_ignored` | 0.0 becomes 0.1, 1000 becomes 10, NaN becomes 1.0, and a huge multiplier cannot overflow the signed delta the legacy path sends |
| `a_sensitivity_of_one_is_the_identity` | the default is exactly the old behaviour, with no float rounding |
| `relative_totals_accumulate_and_wrap` | the existing wrap test, updated for the new return shape |

**End to end, against the real host engine (`crates/viewer/tests/gamepad.rs`).**
`a_sensitivity_scales_the_motion_the_host_injects` sets 2.0 and checks the host
injects `relative 0 20 -8 0 0` for a report of `(10, -4)`; sets 0.5, sends one
pixel twice, and checks the host injects `relative 0 1 0 0 0` once — the
remainder carried, not lost; then sets 0.0 and checks the handle reports the
clamp rather than a dead mouse.

## Design notes worth keeping

- **The multiplier lives with the totals, not in the shell.** Both paths scale
  the same way: the sequenced path sends the scaled total and the legacy path
  sends the scaled delta. A shell that scaled its own deltas would drift from
  the totals the moment the two paths disagreed.
- **`add` returns both the totals and the contribution.** The totals are what
  the sequenced path sends; the contribution is what the legacy path sends. One
  call, one lock, one place where the remainder advances.
- **The sensitivity is per session, not per link.** A resume replaces the link
  and its totals start at zero, so `attach` applies the session's sensitivity to
  the new totals. A person's setting survives a network blip.
- **Clamped, not refused.** A shell that sends 0.0 or a NaN gets a usable mouse
  and a value it can read back, rather than an error it has to handle on a
  settings slider.

## Still open

- 07-M2..M5: the platform pointer locks (WinUI Raw Input, Mac
  `CGAssociateMouseAndMouseCursorPosition`, iPad `prefersPointerLocked`, Android
  `requestPointerCapture`). Each needs its own rig check.
- 07-M6: the host's auto-relative source from `GetCursorInfo`/`GetClipCursor`.
- 03-M5 (FFI) — no shell can reach `set_pointer_sensitivity` yet.
