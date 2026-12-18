# Phase 3 sharp-text refinement off in game mode: 02-M2 (part)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: one of the settings outside the encoder that a Desk/Game switch changes.
The plan's table says sharp-text refinement passes are on in desk mode and off
in game mode; the host ran them unconditionally. The rest of 02-M2 — the policy
intent, the presentation mode, the audio frame size, the NACK window and the
20× rig switch — is still open.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1062 tests, 0 failures (3 of them new) |
| `cargo test -p oyna-host-engine --lib still` | Mac mini | 18 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 971 tests, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`9c40f632`.

**Not verified: the rig check.** The plan's check for 02-M2 is "switch 20× in a
session: no reconnect, no keyframe, switch ≤ 1 s", which needs a live session
and a person pressing the switch. That is owed, and it is the same check the
encoder half of 02-M2 is waiting on.

## What the tests actually pin

`crates/host/src/still.rs`, three new tests:

| Test | What it proves |
|---|---|
| `a_disabled_refiner_never_starts` | a game-mode session never spends a keyframe on a still screen |
| `re_enabling_starts_a_fresh_still_period` | a pass that began in desk mode is forgotten, not finished, when the mode changes |
| `a_disabled_refiner_does_not_see_a_burst_of_new_content` | the frame counters keep moving while refinement is off, and re-enabling does not read that as content that never happened |

## What changed

- **`StillRefiner`** gained `set_enabled` and `enabled`. Disabling forgets the
  pass in flight and clears the cooldown; the frame counters keep tracking, so
  re-enabling does not see a burst of "new content".
- **`crates/host/src/session.rs`**: the refiner task reads the mode policy on
  each tick and enables refinement only in desk mode.

## Design notes worth keeping

- **Refinement is a desk-mode trade.** It spends a keyframe on a still screen so
  text stays crisp. In game mode a keyframe is a latency spike and a game is
  never still, so the trade is wrong there — which is why the plan lists it in
  the mode table rather than as a separate setting.
- **Disabling forgets the pass rather than pausing it.** A pass that began in
  desk mode and finished in game mode would be a keyframe the game did not ask
  for, at the moment the person started playing.
- **The counters keep tracking while disabled.** Otherwise re-enabling would see
  every frame since the switch as new content and re-arm a still period that had
  already passed.

## Still open

- **The rest of 02-M2**: the policy intent, the presentation mode, the audio
  frame size (20 ms → 10 ms), the NACK window, and the 20× rig switch.
- **The rig check**, which is the same one the encoder half is waiting on.
