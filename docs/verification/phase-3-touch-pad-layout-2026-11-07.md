# Phase 3 on-screen gamepad layout: 06-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the shared layout description for the on-screen gamepad — the schema,
the defaults for both orientations, and the validation that repairs a layout
from storage. The overlays themselves (06-M2..M6) are platform work.

## Commit

| Commit | Milestones |
|---|---|
| `3e1b9b6e` | 06-M1 (Rust half) |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 63 test binaries, 1004 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The plan's rig check for 06-M1 is empty ("—"): the schema is arithmetic and
JSON, and the overlays that would exercise it are 06-M2 and 06-M3.

## What the tests actually pin

`crates/viewer/src/touch_pad.rs`, nine tests:

| Test | What it proves |
|---|---|
| `the_defaults_place_every_control_inside_the_safe_area` | every control, in both orientations, is fully inside `0..=1` |
| `the_defaults_hide_the_look_area_and_the_guide_button` | the look area and the Guide button start hidden; the left stick floats and the right half is the right stick |
| `a_control_dragged_past_the_edge_is_pulled_back` | a centre at `1.5` becomes `0.9` for a control `0.2` wide, so it stays reachable instead of half off the screen |
| `a_scale_and_an_opacity_are_clamped` | 1 % becomes 50 %, 10 000 % becomes 200 %, 100 % opacity becomes 80 %, 0 % becomes 20 % |
| `a_nan_centre_becomes_the_middle` | a NaN or infinite centre becomes `0.5` rather than poisoning the rectangle |
| `a_layout_round_trips_through_json` | the document survives a round trip and is camelCase, which is what the Swift and Kotlin sides decode |
| `a_layout_from_an_older_build_gains_the_controls_it_is_missing` | a control added since the layout was saved is placed at its default, the version is bumped, and the repair is reported once |
| `a_layout_with_an_unknown_control_drops_it` | a control this build does not know fails to parse (so the caller falls back to the defaults), and a duplicate is collapsed to one entry |
| `the_editor_can_move_one_control_without_touching_the_others` | moving the A button leaves the B button where it was |

## Design notes worth keeping

- **Fractions of the safe area, never pixels.** The same layout then works on a
  phone and on an iPad and survives a rotation, which is what makes one shared
  schema worth having instead of two platform defaults.
- **Centre plus size, not two corners.** The editor drags a control by its
  middle and resizes it around that middle, so the stored shape is the one the
  editor manipulates.
- **Validation is repair, not refusal.** A person who resized a control past the
  edge should get a usable pad back, not an error screen. `normalise` clamps,
  fills in what is missing, drops what it does not know, and reports whether
  anything changed so a caller writes the repair back once instead of on every
  load.
- **Landscape and portrait are laid out separately.** The bottom of a portrait
  screen is where a thumb rests, so the sticks move up and the face buttons in;
  one layout stretched to both would put the sticks under the palm.

## Still open

- **The FFI binding.** The plan's milestone says "in Rust + FFI", and there is
  no viewer FFI crate yet: `crates/core-ffi` is the pairing surface and
  `crates/oyna-win-ffi` is the WinUI presenter. The binding lands with 03-M5,
  which owns the viewer FFI surface, so neither app can call this yet.
- 06-M2..M6: the Android and iPad overlays, the editor, the look area and
  haptics, and the accessibility pass.
