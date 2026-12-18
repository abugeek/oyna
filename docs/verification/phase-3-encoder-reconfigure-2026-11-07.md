# Phase 3 encoder reconfigure without a keyframe: 02-M2

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: a Desk/Game switch changes the frame rate and the bitrate, and the
Windows host now applies that by reconfiguring the live NVENC session instead of
restarting it. The plan's rig check — switch 20× in a session, no reconnect, no
keyframe, switch ≤ 1 s — is **owed**: it needs a live session with a viewer.

## Commits

| Commit | Milestones |
|---|---|
| `880e6155` | 02-M2 (the decision, the nvenc fixes, the worker) |
| `1e7ca868` | the build record's own copies |
| `d125f461` | the tuning enum is `Copy` |
| `fa375b5d` | the two clippy findings the Windows build saw |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 67 test binaries, 1058 tests, 0 failures |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 67 test binaries, 0 failures |

The rig's `master` stayed at `c4d5038a`; the runs used a detached worktree at
`fa375b5d`.

The rig caught three Windows-only failures the Mac could not: `InitParams` takes
the codec, preset and tuning by value, so the build record a reconfigure reads
them back from had nothing left; `NVencTuningInfo` had no `Copy`, so it could
not be kept at all; and a `clone` on a type that then became `Copy` is a clippy
error under `-D warnings`.

## What the tests actually pin

`crates/host/src/encoder_change.rs`, eight tests:

| Test | What it proves |
|---|---|
| `the_same_settings_change_nothing` | an unchanged target does no work, so the per-frame check is free |
| `a_frame_rate_and_bitrate_change_is_a_reconfigure` | the Desk/Game switch: 60 → 120 fps and a new bitrate, with no keyframe |
| `a_bitrate_only_change_is_a_reconfigure` | an ABR step is a reconfigure too |
| `a_frame_rate_only_change_is_a_reconfigure` | so is a frame-rate cap |
| `a_geometry_change_is_a_rebuild` | the input resource is registered at a fixed size, so this cannot be a reconfigure |
| `a_geometry_change_wins_over_a_bitrate_change` | one rebuild, not a reconfigure followed by a rebuild |
| `a_profile_change_is_a_rebuild` | NVENC reads the preset at initialisation and does not swap it in place |
| `a_profile_change_wins_over_a_frame_rate_change` | the expensive case is decided first |

## Design notes worth keeping

- **The decision is pure and lives in the engine crate.** The Windows capture
  worker only carries it out, so the rules are tested on a machine with no GPU.
  That is also why the geometry and profile cases are checked before the rate
  cases: a change that needs both is one rebuild.
- **Three bugs in the vendored nvenc crate had to be fixed first.**
  `nvEncReconfigureEncoder` was declared as taking only the encoder, so calling
  it would have passed whatever was in the second register as the parameters
  pointer. `NV_ENC_RECONFIGURE_PARAMS` had two `u32`s where the C struct has one
  bitfield word, making it four bytes too long — harmless for the call, because
  the driver reads only the fields it knows, but wrong. And the initialise block
  was built inline in `init_encoder`, so a reconfigure had no way to build the
  same block; it is now a shared `raw_init_params`.
- **Both flags stay off.** `resetEncoder` drops the reference frames and
  `forceIDR` asks for a keyframe; either would defeat the point. `ReconfigureParams`
  exposes them because a caller that wants a clean start without a new session
  has a real use for them, but a mode switch sets neither.
- **The worker keeps the config it initialised from.** A reconfigure block
  points at it and NVENC re-reads the whole thing, so a field left at zero would
  silently change the stream.
- **A rebuild is `state = None`.** The next frame re-initialises through the
  same path a session start uses, which already reads the desired size and
  emits an IDR first. That is the honest cost of a geometry change, and it is
  why the common case is not this.
- **The `R` command now carries the frame rate.** It was `R width height
  bitrate` and the worker logged it and kept its encoder; it is now `R width
  height bitrate fps`, parsed strictly, with a malformed line ignored rather
  than guessed at — a wrong size would rebuild the encoder for nothing.

## Still open

- **The rig check.** Switch 20× in a live session and confirm no reconnect, no
  keyframe and a switch under a second. This needs a viewer attached.
- **The rest of 02-M2.** The plan's row also covers "the Windows host applies
  the game settings" — the policy intent, the presentation mode and the audio
  frame size. The encoder half is what this record covers; the settings that
  live outside the encoder are still to wire.
