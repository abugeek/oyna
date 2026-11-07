# The matched session: the screen goes dark and comes back

2026-11-07. Phase 3, plan 11, milestones 11-M2 and 11-M3.

The half of "Match this screen" that actually changes the machine: the virtual
display becomes the only display that is scanning out, the PC's own screen goes
dark for the session, and both are undone when the session ends.

## What was built

`DisplayConfig` gained two calls.

`isolate(target_id)` supplies a one-path configuration to `SetDisplayConfig`,
so the OS turns every other display off. The mode array is rebuilt to hold just
that path's two modes and the path's indices are rewritten to point at them,
because `SetDisplayConfig` wants the modes a path references to be in the array
it is given, and the array `QueryDisplayConfig` returned is indexed for the
whole topology.

`target_named(name)` finds a display by the friendly name Windows shows in
Display settings. For the virtual display that name comes from the EDID's
monitor-name descriptor, and it is the same name the capture side matches on —
so the display that is isolated is the display that is captured, by
construction rather than by two pieces of code agreeing.

`TopologyGuard::isolate` makes the change and, if it fails, puts the topology
back and clears the file before returning the error. A session that never
started must not leave a dark screen behind.

`MatchedSession` ties the two halves together:

1. Save the topology. This happens **before** the virtual display exists, so
   the file describes the machine as the person left it and the restore is
   exact — not "the machine with a virtual display on it".
2. Add the virtual display at the viewer's size and rate.
3. Wait for Windows to bring it up, in both the monitor list and the topology.
   The two do not happen together, so they are waited on separately.
4. Isolate it.

The guard is declared before the display, so it is dropped first: the physical
display comes back before the virtual one goes away, and there is never a
moment with nothing to draw on.

## Verification

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean, Mac and rig |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean, Mac and rig |
| `cargo test --workspace --exclude oyna-tauri` | **1159** on Mac, **1071** on rig, 0 failures |
| `oyna-windows-host` on the rig | 79 passed, 4 ignored |
| `isolating_the_only_display_changes_nothing` (real API, session 1) | pass |

The real-API test is the one that matters here. A machine with a single screen
is already in the state a session wants, so isolating it changes nothing — but
it does exercise the mode-index remapping against the live `SetDisplayConfig`,
which is the part a fake cannot test. It ran in session 1 through a scheduled
task, and the display kept its 2560×1440 at 300.002 Hz.

Two Windows-only clippy findings came out of the rig run and were fixed:
writing a union field is safe, so the block around the mode-index rewrite was
an unnecessary `unsafe`; and `DisplayConfigGetDeviceInfo` takes a raw pointer,
so the borrow is spelled `&raw mut`.

## What is owed

- **The switch itself.** The persistent "Match this screen" setting, the
  per-session override next to Desk/Game/Auto, and the first-time-only
  confirmation. `MatchedSession` is the mechanism; nothing calls it yet.
- **The capability gate** (plan 08): the switch is only offered when the
  display can actually do the viewer's mode.
- **Handing the monitor index to the capture pipeline.** `MatchedSession::monitor`
  returns it; the engine does not take it yet.
- **The whole thing on a real driver.** All of the above is tested against a
  fake driver and a fake display configuration, because the driver cannot be
  installed while Secure Boot is on. See the
  [M1 record](phase-3-virtual-display-driver-2026-11-07.md).
