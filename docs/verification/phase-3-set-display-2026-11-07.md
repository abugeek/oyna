# `SET_DISPLAY` reaches both ends: 08-M1 follow-up

**Date:** 2026-11-07
**Plan:** [08 — high refresh and VRR](../plans/phase-3/08-high-refresh-and-vrr.md), 08-M1
**Commit:** `a32d3aba`

The [display capability record](phase-3-display-capability-2026-11-07.md) ended
with "the viewer does not send `SET_DISPLAY` yet, and the host does not act on
it". This closes that: the packet now has a sender, a handler, and a rule.

## The rule

Three caps, and the smallest wins:

| Cap | Where it comes from | Why |
|---|---|---|
| The viewer's screen | `SET_DISPLAY` | a frame the screen cannot show is wasted |
| The host's output refresh | `output_refresh_hz(monitor)` | a frame the display cannot scan out is a duplicate |
| What the person set | `EngineConfig::fps` | it is their machine |

`DisplayPolicy` holds all three. A viewer that has not said what its screen is
gets the policy cap: guessing low would waste a fast screen, and the first
`SET_DISPLAY` corrects it. A host that cannot report its output refresh is
treated as having no cap, not as having a cap of zero — a host that cannot tell
is not a host that cannot scan.

## The handler

`CONTROL_SET_DISPLAY` was falling through to the catch-all arm and being
silently ignored. It now records the capability and retargets the encoder **only
when the cap actually moved**, so a viewer that re-sends the same screen — which
it does whenever the window is resized, not just when it moves screens — costs
nothing.

`control::set_fps` is now the one clamp-and-reconfigure path, shared with
`CONTROL_SET_FPS`. Before, the clamp lived inline in the `SET_FPS` arm; a second
caller would have meant a second clamp, and the two would have drifted.

## The sender

`SessionHandle::report_display(DisplayCapability)` enqueues the packet. It
refuses a capability that names no rate, which the host would refuse anyway, and
a closed session.

The platform layer calls it — the viewer crate does not know which screen its
window is on. That is the same split as `set_mode`: the crate owns the wire, the
shell owns the screen.

## Tests

`crates/host/src/display_policy.rs`, ten tests:

| Test | What it proves |
|---|---|
| `a_viewer_that_has_not_said_gets_the_policy_cap` | the default is not a guess |
| `a_slow_screen_lowers_the_cap` | the plan's 60 Hz laptop case |
| `a_fast_screen_does_not_raise_the_policy_cap` | the person's setting is a ceiling, not a floor |
| `the_host_output_refresh_caps_a_fast_screen` | a 120 Hz screen on a 60 Hz PC tops out at 60 |
| `a_host_that_cannot_report_its_refresh_does_not_cap` | `None` is not zero |
| `moving_to_a_slower_screen_lowers_the_cap_again` | the screen-change case |
| `the_same_screen_twice_changes_nothing` | no needless reconfigure |
| `a_variable_screen_is_capped_by_its_top_rate` | the VRR floor is not the cap |
| `a_zero_rate_is_read_as_one_rather_than_as_no_cap` | wrong but safe beats wrong and unsafe |
| `nothing_goes_above_the_ceiling` | 240 is the ceiling |

`crates/host/src/tests.rs`, two session tests against the real engine:

- `the_viewers_screen_caps_the_frame_rate` — a session starts at the hello's
  60 fps, the viewer reports a 30 Hz screen, and the capture handle is retargeted
  to 30.
- `a_screen_faster_than_the_policy_cap_changes_nothing` — a 240 Hz variable
  screen against a 60 fps policy cap leaves the encoder alone.

`crates/viewer/tests/display.rs`, two tests against a real pinned-TLS host:

- `a_viewer_can_tell_the_host_what_its_screen_can_do` — a fixed and then a
  variable capability are both accepted.
- `a_capability_that_names_no_rate_is_not_sent` — a zero is refused before it
  reaches the wire.

## Verification

| Check | Mac | Rig (`win-pc`) |
|---|---|---|
| `cargo fmt --all -- --check` | clean | — |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean | clean (`--exclude oyna-tauri`) |
| `cargo test --workspace --exclude oyna-tauri` | 1196 passed, 0 failed | 1108 passed, 0 failed |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify`; the rig's `master`
was left at `c4d5038a` and the worktree was removed afterwards.

## Still open

- **08-M2** is what makes the ceiling reachable rather than theoretical: 240 Hz
  capture timing, NVENC settings per fps, and the NACK window per fps. Until
  then a 240 Hz screen is capped by the encoder, not by the policy.
- **No platform layer calls `report_display` yet.** WinUI, iOS, Android and the
  Mac viewer each need to read their screen's rate and call it on connect and on
  a screen change. The wire and the rule are ready.
- **The size half of the gate.** `DisplayPolicy` caps the rate only. A viewer
  asking for a size the host cannot produce is still clamped by
  `CaptureConfig`'s `clamp`, silently.
