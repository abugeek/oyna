# Phase 3 host pad latency probe hook: 04-M5

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the hook 13-M0 needs to measure button-to-`XInputGetState` p95. The
virtual-pad backend itself (04-M2..M4) is blocked on ViGEmBus, which is a kernel
driver and a reboot; this milestone is the engine-side timestamp that the probe
reads, and it does not depend on the driver.

## Commit

| Commit | Milestones |
|---|---|
| `b8a2d0b7` | 04-M5 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 64 test binaries, 1028 tests, 0 failures |
| `cargo test --workspace --exclude oyna-tauri` | rig (`win-pc`, Windows 11, RTX 5070) | all binaries pass |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig | clean |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this commit;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

The plan's rig check ("button → `XInputGetState` p95 recorded") is still open:
it needs a virtual pad, which needs the driver. What is verified here is that
the timestamp the probe will read is right.

## What the tests pin

`crates/host/src/gamepad.rs`, two tests:

| Test | What it proves |
|---|---|
| `a_button_change_is_timestamped_and_a_repeat_is_not` | a press stamps the moment; a keep-alive with the same buttons does not move it; a release stamps again; every snapshot moves `last_update` |
| `a_slot_that_was_never_attached_has_no_button_change` | an unattached slot answers `None` rather than a zero time |

## Design notes worth keeping

- **Two stamps, not one.** `last_button_change` is what the probe compares
  against the moment it sees the button through `XInputGetState`; `last_update`
  is what tells "the viewer stopped sending" from "the game did not see the
  press". A single stamp would conflate a silent viewer with a slow sink.
- **A repeat must not move the button stamp.** A viewer sends a keep-alive every
  50 ms, so a stamp that followed every snapshot would measure the keep-alive
  interval and report a latency that is really a heartbeat.
- **The stamp is taken before the sink call, not after.** The sink is required
  not to block, so the two are the same instant to within a microsecond, and
  taking it first means a sink that panics still leaves a usable stamp.
- **The hook is in the engine, not the backend.** 04-M2..M4 are blocked on the
  driver; putting the timestamp in `PadSlots` means the probe and its tests work
  today, and the ViGEm backend inherits it for free when it lands.

## Still open

- The plan's rig check, which needs ViGEmBus installed (04-M2..M4).
- 13-M0's harness itself, which is what consumes this hook.
- 04-M3 (rumble listener → OYN2 16) and 04-M4 (driver detection, status,
  install prompt, packaging), both blocked on the same driver.
