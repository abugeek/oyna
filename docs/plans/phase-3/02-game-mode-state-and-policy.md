# 02 — Game mode state and policy

Decisions: G9 (automatic + manual), P4 (policy intent), P5 (host detection).
Dependencies: 03-M1 (capabilities), [adaptive-streaming-policy.md](../../design/adaptive-streaming-policy.md).

## Goal

One session-wide **Desk / Game** state that host and viewer always agree on,
which switches every latency-relevant setting in one step, without a reconnect.

**User-visible outcome:** connect a controller or start a full-screen game and
the session turns into game mode within a second (a small "Game mode" chip
appears for 3 s); a Desk/Game switch in the session toolbar overrides it.

**Non-goals:** per-game profiles; changing the host's own display settings
(plan 11 does the virtual display).

## Current state (verified)

- `crates/stream-policy` has `Intent::{Saver, Balanced, Quality, Latency}`;
  `Latency` "keeps frame rate over resolution". Nothing selects `Latency`
  automatically.
- Control commands 1–3 and 20–27 exist (`crates/protocol/src/control.rs`);
  `SET_FPS` (3) exists. No mode command.
- Viewer settings for fps and relative mouse exist in Tauri (`StreamView.tsx`)
  and partly in WinUI (`SessionOptions.cs`).

## Design

### State and message

- `enum SessionMode { Desk, Game }` in `crates/protocol`, plus
  `ModeSource { Manual, ControllerConnected, HostFullscreen }`.
- Control command **28 `SET_MODE`**: `mode u8, source u8`. Either side may send
  it. Rules (one implementation in `crates/viewer` and `crates/host`, shared
  test table):
  - A `Manual` choice on the viewer pins the mode for the session; automatic
    sources are then ignored until the viewer clears the pin ("Auto").
  - Automatic sources: the viewer sends `ControllerConnected` when its first pad
    attaches; the host sends `HostFullscreen` (P5). Leaving game mode
    automatically happens only when **both** sources are gone for 10 s.
  - The host confirms with the same command; the viewer applies settings only
    after the confirmation, so both switch on the same frame boundary.
- Capability `"game": {"version": 1}` from the host (Windows only, G1). Without
  it the viewer hides the switch and never sends `SET_MODE`.

### What game mode changes

| Setting | Desk | Game |
|---|---|---|
| Policy intent | person's choice (default Balanced) | `Latency` |
| Fps cap | 60 (or person's) | viewer display max, capped by host (plan 08) |
| Presentation | latest-wins, vsync | latest-wins, tearing/VRR where allowed (plan 08/09) |
| Input | UDP when available | UDP required when available; relative + gamepad kinds (plan 03) |
| Local cursor (Phase 1 plan 10) | on | off while pointer-locked |
| Sharp-text refinement passes | on | off |
| Audio frames / jitter target | 20 ms / desk target | 10 ms (5 ms after G-S8) / game target (plan 12) |
| FEC/NACK | unchanged | NACK window shortened to one frame interval at ≥ 120 fps |
| Keyframe on switch | — | none: rate-control reconfigure, then the next frame (no IDR storm) |

The host applies encoder changes through NVENC reconfiguration
(`nvEncReconfigureEncoder`) — the README notes rate-control reconfiguration is
not yet wired into ABR; M2 wires it, which also fixes that gap.

### Host full-screen detection (P5)

- `crates/windows-host/src/game_detect.rs`: every 1 s,
  `SHQueryUserNotificationState`; `QUNS_RUNNING_D3D_FULL_SCREEN` or
  (`QUNS_BUSY` and the foreground window's monitor rect equals the captured
  output) → candidate. Debounce 3 s on, 10 s off. Emits `HostFullscreen`.
- Logged with `tracing::info!` including the process name only at debug level
  (privacy, Phase 1 plan 14).

### Viewer UI

- Session toolbar: a segmented **Desk | Game | Auto** control (WinUI, Mac,
  iOS, Android); compact icon on phones. Accessible names per Phase 1 plan 15.
- Chip "Game mode" for 3 s on automatic switches, with an "Undo" action that
  sends a manual `Desk`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `SessionMode`, `SET_MODE`, capability, shared rule table in `crates/protocol` + `crates/viewer` + `crates/host` | rule-table tests (pin, auto on, auto off after 10 s, both sources), encode/decode vectors | — |
| M2 | Windows host applies the game settings; NVENC reconfigure without IDR | unit tests on the settings diff; encoder reconfig test behind the NVENC test feature | switch 20× in a session: no reconnect, no keyframe, switch ≤ 1 s |
| M3 | Viewer switch UI on WinUI, Mac, iOS, Android | UI tests where they exist (XCUITest, Espresso, FlaUI) | manual switch on each viewer |
| M4 | Viewer `ControllerConnected` source (after 05-M1) | rule tests | plug a pad → game mode |
| M5 | Host `HostFullscreen` detection | unit tests on the debounce with a fake clock | start/exit 3 games: on within 4 s, off within 11 s |

## Failure and recovery

- Host without `game` capability → no switch shown, desk mode as today.
- `SET_MODE` unanswered for 2 s → viewer stays in its previous mode and logs a
  warning; the switch shows the old state.
- NVENC reconfigure fails → host logs, falls back to an IDR with the new
  settings once, and reports it in telemetry.
