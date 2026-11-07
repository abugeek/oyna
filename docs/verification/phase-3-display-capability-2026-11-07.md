# Phase 3 display capability and host frame-rate ceiling: 08-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the negotiation that lets game mode stream at the refresh of the screen
showing the session, capped by what the host can produce. Neither side knew the
other's number, so a 120 Hz tablet on a 60 Hz PC asked for frames that never
arrived and every one of them was a late frame.

## Commits

| Commit | Milestones |
|---|---|
| `42b76707` | 08-M1 |
| `9729f3d9` | 08-M1 fix: a pre-existing clippy failure in `windows-host` |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig (`abupc`, Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 64 test binaries, 1026 tests, 0 failures |
| `cargo test -p oyna-windows-host` | rig | 28 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this commit;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

The plan's rig check for M1 is "—": this milestone is negotiation and policy,
and the sustained 1080p240 / 1440p144 measurement is M2's.

## What the tests pin

`crates/protocol/src/display.rs`, eight tests:

| Test | What it proves |
|---|---|
| `a_fixed_screen_round_trips` | 60 Hz survives pack and unpack |
| `a_variable_screen_round_trips` | 240 Hz with a 48 Hz floor survives |
| `the_packed_value_is_the_documented_layout` | the bit layout is the one in the doc comment |
| `a_variable_range_above_the_top_is_read_as_fixed` | a confused viewer is read as a fixed screen, not rejected |
| `a_zero_refresh_rate_is_not_a_capability` | a viewer that does not know its screen sends nothing |
| `another_command_is_not_a_display_capability` | `SET_FPS` is not mistaken for `SET_DISPLAY` |
| `the_packet_is_a_control_frame` | the message rides an ordinary control payload |
| `the_json_object_names_the_three_fields` | the viewer's own capabilities document uses the same names |

`crates/stream-policy/src/lib.rs`, seven tests:

| Test | What it proves |
|---|---|
| `a_120_hz_screen_on_a_60_hz_host_tops_out_at_60` | the plan's mismatch case; `host_display_limited()` is true |
| `a_120_hz_screen_on_a_120_hz_host_reaches_120` | the ladder still offers 120 fps when both ends can |
| `moving_to_a_60_hz_screen_rebuilds_the_ladder` | the plan's screen-change case |
| `a_host_that_says_nothing_is_not_a_limit` | an older host is not read as a zero ceiling |
| `a_host_ceiling_of_zero_is_not_a_ceiling` | `maxFps: 0` means "no limit known" |
| `the_host_ceiling_does_not_raise_a_slow_screen` | a 240 Hz host cannot make a 60 Hz screen show 240 fps |
| `setting_the_same_ceiling_twice_holds` | a repeated capability does not rebuild the ladder |

`crates/host/src/tests.rs`, one test: `capabilities_advertise_the_host_frame_rate_ceiling`
pins that `maxFps` is additive (removing it gives back the golden document
byte for byte) and that `None` and `Some(0)` both advertise nothing.

## Design notes worth keeping

- **The capability rides a control command, not a new packet.** `SET_DISPLAY`
  (29) packs `maxHz` in bits 0..16, `vrrMinHz` in 16..24 and a `vrr` bit into
  the four-byte value every control payload already has. That is the same
  choice `SET_MODE` made, and it means an older host ignores it rather than
  failing to parse it.
- **A confused capability is read, not rejected.** A variable range whose floor
  is above its top becomes a fixed screen at the top rate. The worst outcome of
  a wrong guess here is one frame-rate step; refusing the message would leave
  the host on its default for the whole session.
- **`maxFps` is the output's current mode, not its maximum.** A 240 Hz panel
  running at 60 Hz scans out at 60, and that is the rate the stream can match.
  Advertising the panel's maximum would promise frames the compositor never
  produces.
- **A backend that cannot say advertises nothing.** `output_refresh_hz` defaults
  to `None`, which a viewer reads as no ceiling. A wrong ceiling caps a session
  that could have run faster, which is worse than no ceiling at all.
- **The ceiling lives on the policy, not on `Capabilities`.** Putting it in
  `Capabilities` would have changed `OpPolicyCapabilities`, the C struct the
  Swift and Kotlin clients pass across the FFI, for a value that is a session
  fact rather than a platform one. `set_host_max_fps` rebuilds the ladder
  without touching that ABI.
- **`host_display_limited()` is the sentence, not the number.** The plan wants
  the session to say "Limited to 60 fps by the PC's display"; that is true
  exactly when the host's ceiling is below the screen's refresh, and it is the
  policy that knows both.

## Still open

- The viewer does not send `SET_DISPLAY` yet, and the host does not act on it:
  both belong with 02-M2 ("the Windows host applies the game settings"), which
  is where the game-mode fps is actually chosen. The protocol and the policy are
  ready for it.
- 08-M2 (240 Hz capture timing, NVENC settings per fps, NACK window per fps),
  which is what makes the ceiling reachable rather than theoretical.
- 08-M3 (WinUI tearing/VRR in full screen), 08-M4 (Apple 120 Hz, after plan 09),
  08-M5 (Android 120 Hz) and 08-M6 (decoder warm-up and `decodeFpsMax`).
- The rig's own display refresh is now advertised, but nothing has measured
  whether the encoder keeps up at 1440p144 — that is 08-M2's rig check.
