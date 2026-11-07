# Phase 3 viewer game mode source: 02-M4

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the viewer's half of the Desk/Game rule table — the `ControllerConnected`
source, the confirmation path, and the "Auto" button. The host's half (02-M1)
was already merged; this milestone is what makes a pad actually turn the session
into game mode.

## Commit

| Commit | Milestones |
|---|---|
| `54ecd49f` | 02-M4 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 63 test binaries, 984 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The end-to-end tests drive the real `crates/host` engine over a pinned-TLS
session on loopback, so the host's own rule table, its confirmation and its
ten-second clock are its own code. The rig check in the plan ("plug a pad → game
mode") stays open with the rest of plan 02 until 04-M2 gives the Windows host a
real sink; the loopback tests cover the same path with a recording sink.

## What the tests actually pin

**The viewer's state (`crates/viewer/src/session.rs`).** `ModeState` is two
things on purpose: the shared policy, which records what this viewer asked for
and why, and the mode the host confirmed. The shell's settings follow the
confirmation.

| Test | What it proves |
|---|---|
| `a_request_does_not_move_the_confirmed_mode` | a request moves the policy but not the confirmed mode; the confirmation is what moves it; a repeat confirmation is a no-op |
| `a_repeated_request_is_not_sent_twice` | a request the table does not move sends nothing |
| `a_pin_survives_an_automatic_source_and_clears_on_auto` | a manual pin makes an automatic source a no-op, and "Auto" hands the mode back to the source that is still present |
| `the_ten_second_rule_fires_once_and_asks_for_auto` | the rule fires at exactly ten seconds, once, and does not move the confirmed mode |
| `a_new_link_re_announces_what_the_viewer_knows` | a resume repeats the pin, or the attached pad, because the host's new session has a fresh table |

**The shared table (`crates/protocol/src/mode.rs`).** Two new tests:
`the_ten_second_rule_echoes_itself_without_pinning` (the echo must not pin, or
the next pad would be ignored for the rest of the session) and
`an_auto_echo_hands_the_mode_back_to_the_sources` (Auto clears a pin, which is
what the viewer's Auto button needs).

**End to end, against the real host engine (`crates/viewer/tests/mode.rs`).**

| Test | What it proves |
|---|---|
| `the_first_pad_turns_the_session_into_game_mode` | the host advertises `game`, the session starts at the desk, the first pad produces exactly one `(Game, ControllerConnected)` confirmation, and a second pad produces none |
| `the_last_pad_leaving_waits_ten_seconds_before_the_desk` | the last pad leaving does not move the mode; the host's own clock ends it with `(Desk, Auto)`; the viewer is not left pinned, so the next pad enters game mode again |
| `a_manual_choice_pins_the_mode_until_auto` | a manual desk choice holds while the pad is still attached, and "Auto" returns to game mode |
| `a_host_without_the_capability_never_hears_about_the_mode` | no `game` object means no switch: `set_mode` and `clear_mode_pin` do nothing and no `SET_MODE` is sent |

## Design notes worth keeping

- **`ModeSource::Auto` (wire 3) exists because the ten-second rule has no
  source to name.** Sending the automatic leave as `Manual` pinned the mode on
  the other end, so the next pad could not enter game mode again — a defect the
  end-to-end test now covers. `Auto` sets no source and clears a pin on both
  ends, which is also exactly what the viewer's "Auto" button needs, so one
  value serves both.
- **The viewer applies the confirmation, not its own request.** Both ends run
  the same table, so the viewer's request and the host's answer agree; applying
  the answer is what keeps them on the same frame boundary when they do not
  (a host that cannot reconfigure its encoder, for instance).
- **The first pad and the last pad, not every pad.** A second controller must
  not re-send `SET_MODE`, and a controller that reconnects after a battery
  change must not flap the session — the ten-second rule is what absorbs that.
- **`mode_task` is per link.** A resume is a new host session with a fresh
  table, so the task re-announces the viewer's sources before it starts ticking.
  It ticks once a second, which is a tenth of the rule's own resolution.

## Still open

- 02-M2 (the Windows host applies the game settings; NVENC reconfigure without
  an IDR) and 02-M5 (`HostFullscreen` detection). Until 02-M2, the host confirms
  the mode but changes no encoder setting.
- 02-M3 (the Desk/Game/Auto switch on WinUI, Mac, iOS and Android). The library
  side is ready: `game_capability`, `mode`, `mode_pinned`, `set_mode`,
  `clear_mode_pin` and `on_mode`.
- 03-M5 (FFI) — no shell can reach those methods yet.
