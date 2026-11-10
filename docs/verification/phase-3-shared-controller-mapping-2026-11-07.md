# Phase 3 shared controller mapping: 05-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: one mapping table from a platform's raw controller report to the wire
snapshot the host already understands, plus the gyro-to-mouse mapper. Every
platform layer (05-M2..M4) hands over a `RawPad` and gets the same result, so a
controller feels the same on a Mac, an iPad, an Android phone and the WinUI
shell.

## Commit

| Commit | Milestones |
|---|---|
| `404ad4cd` | 05-M1 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 61 test binaries, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The mapping is pure arithmetic over `f32` and `u16`, so it is fully covered by
the workspace tests; no device is needed to prove it. The platform bindings that
will feed it are 05-M2..M4 and are where the hardware checks belong.

## What the tests actually pin

**The golden vectors (`crates/viewer/tests/gamepad_vectors.json`).** Fourteen
hand-written cases, each a raw report and the snapshot it must produce, with
`stickTolerance: 2` and `triggerTolerance: 1` stated in the file so the
tolerance is part of the contract rather than a number hidden in the test. The
Rust test (`crates/viewer/tests/gamepad_vectors.rs`) replays every case. The
file is the artefact the other platforms will read, so a Swift or Kotlin port
can be checked against the same numbers.

**The mapping itself (`crates/viewer/src/gamepad.rs`).**

| Test | What it proves |
|---|---|
| `every_vector_maps_as_the_contract_says` | all 14 vectors, sticks within 2 and triggers within 1 |
| `the_gyro_drives_the_right_stick_only_while_the_modifier_is_held` | a ratcheted gyro contributes nothing with the modifier up and drives the right stick with it down |
| `the_gyro_subtracts_its_calibration_and_can_invert_pitch` | calibration is subtracted before scaling, and the pitch inversion flips the sign |
| `the_gyro_adds_to_the_stick_and_clamps` | gyro output adds to the stick and saturates at the unit circle instead of wrapping |
| `relative_mouse_output_is_taken_once` | `take_gyro_mouse` drains the accumulator, so a second call returns zero |
| `a_disabled_gyro_contributes_nothing` | a disabled config leaves the stick untouched even with a large sample |

**End to end, against the real host engine (`crates/viewer/tests/gamepad.rs`).**
`a_raw_report_reaches_the_host_through_the_shared_mapping` builds a `RawPad`
with half a trigger and a stick past the deadzone, calls
`SessionHandle::update_pad_raw`, and parses the snapshot the host recorded. It
asserts the trigger is 32100 ± 1, the other trigger is 0, the stick is
16384 ± 2 and the other axis is 0 — so the test pins the mapping's output, not
the mapping's implementation.

## Design notes worth keeping

- **The deadzone is circular and rescales.** `deadzone()` clamps the stick
  vector's magnitude to the unit circle before applying the deadzone, so a
  diagonal is not faster than a cardinal, and it rescales the remainder to the
  full range so the stick still reaches the edge. `STICK_DEADZONE` is 0.08.
- **The trigger has a threshold and a linear sweep.** `TRIGGER_THRESHOLD` is
  0.02, which is what keeps a resting trigger at zero on controllers whose
  sticks do not quite return to centre. The sweep is linear to 0..=65535, which
  is why half a trigger is 32100 and not 32768: the threshold is subtracted
  before the scale.
- **The mapper lives beside the pad.** `SessionShared.mappers` is a
  `Mutex<BTreeMap<u8, PadMapper>>` keyed by pad index, inserted by `attach_pad`
  and removed by `detach_pad`. `update_pad_raw`, `set_pad_gyro`,
  `calibrate_pad_gyro`, `pad_gyro` and `take_pad_gyro_mouse` all reach the same
  state the wire path uses, so a platform layer never holds a second copy of the
  mapping and cannot drift from it.
- **Gyro is ratcheted, not absolute.** The modifier gates the sample, so a
  player can re-centre the controller without the view moving; the accumulator
  is drained by `take_gyro_mouse` and turned into relative motion by the caller.

## Still open

- 05-M2..M4: the platform bindings (Swift in `apple-client-core`, Kotlin on
  Android, C# in WinUI) that produce `RawPad` from a real controller.
- 05-M5 (gyro aiming settings UI per platform) and 05-M6 (controller latency in
  the 13-M0 harness).
- 03-M5: the FFI surface that lets those shells call `attach_pad` /
  `update_pad_raw` at all.
