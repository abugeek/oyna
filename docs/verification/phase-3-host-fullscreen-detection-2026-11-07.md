# Phase 3 host full-screen detection: 02-M5

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the host's own reason to enter game mode. A game that takes the screen
turns the session into game mode without the person touching a switch, and
leaving it turns the session back. The viewer's half (02-M4) was already merged.

## Commit

| Commit | Milestones |
|---|---|
| `9e3f0501` | 02-M5 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 63 test binaries, 1004 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `cargo check -p oyna-windows-host --all-targets` | rig (`win-pc`, Windows 11, RTX 5070) | clean |
| `cargo test -p oyna-host-engine -p oyna-windows-host -p oyna-viewer --lib` | rig | 128 + 28 + 99 tests, 0 failures |

The Windows half is `#[cfg(target_os = "windows")]`, so it does not compile on
the Mac. It was checked on the rig from a worktree at `D:/tmp/oyna-verify` on
this branch, with the rig's own `target/` reused. The plan's rig check ("start
and exit three games: on within 4 s, off within 11 s") is still open: it needs a
person at the machine to start a game, and the debounce it would exercise is
covered by the fake-clock tests below.

## What the tests actually pin

**The debounce (`crates/host/src/game_detect.rs`).**

| Test | What it proves |
|---|---|
| `a_candidate_has_to_hold_for_three_seconds` | one millisecond short is not enough, three seconds is, and a repeat changes nothing |
| `leaving_takes_ten_seconds` | the same for the way out, at ten seconds |
| `a_flicker_never_counts` | a game that drops out of full screen for two seconds and comes back never leaves game mode: the clock restarts when it returns |
| `a_candidate_that_never_holds_is_never_reported` | a candidate that alternates every half second is never reported |
| `a_clock_that_goes_backwards_does_not_fire` | a resume restarts the session clock, and the smaller value is not read as a long wait |
| `the_platform_without_a_source_never_reports` | `NoFullscreen` is the honest answer on a platform that cannot tell |

## Design notes worth keeping

- **The debounce is asymmetric on purpose.** Entering game mode is cheap and
  reversible, so three seconds is enough to be sure; leaving it changes the
  encoder, so ten seconds is the same window the shared rule table uses for its
  own automatic leave. A game that flickers out of full screen therefore never
  leaves game mode at all.
- **`QUNS_BUSY` is deliberately not a candidate.** It is what a full-screen
  video call, a slideshow and a game that took exclusive full screen all report,
  so treating it as a game would turn the session into game mode during a
  meeting. The plan's second half — `QUNS_BUSY` plus a foreground window that
  covers the captured output — needs the foreground window's rect and the
  monitor it is on, and is a separate change with its own rig check.
- **The detector is per session, the source is per host.** Each session has its
  own rule table, so each has its own debounce; the platform question is the
  same for all of them, so `Backends.fullscreen` is one `Arc`.
- **A failure to ask is "no".** A host that cannot tell must not claim a game is
  running, because that would switch the encoder on a guess.
- **The Mac host passes `None`.** It has no detector yet, so it never enters
  game mode on its own; the viewer's pad source still works there.

## Still open

- The plan's rig check: start and exit three games, on within 4 s and off within
  11 s. Needs a person at the rig.
- `QUNS_BUSY` plus the foreground-window rect, for a game that takes exclusive
  full screen without reporting `QUNS_RUNNING_D3D_FULL_SCREEN`.
- 02-M2 (the host applies the game settings; NVENC reconfigure without an IDR).
  Until it lands, the host confirms the mode and changes no encoder setting.
- 02-M3 (the Desk/Game/Auto switch on the four viewers).
