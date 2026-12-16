# Phase 3 viewer FFI: 03-M5 (Swift half) and 06-M1 (binding)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: `crates/viewer-ffi`, the UniFFI surface that carries the shared viewer
logic — the controller mapping (05-M1), the on-screen gamepad layout (06-M1) and
the Desk/Game rule table (02-M1) — into Swift. The Android JNI half of 03-M5 is
still open; nothing here is Android-specific.

## Commit

| Commit | Milestones |
|---|---|
| `95c668f1` | 03-M5 (Swift half), 06-M1 (FFI binding) |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 67 test binaries, 1037 tests, 0 failures |
| `cargo test -p oyna-viewer-ffi` | Mac mini | 9 tests, 0 failures |
| `swift build` | Mac mini, `apple-client-core` | succeeds |
| `swift test` | Mac mini, `apple-client-core` | 52 tests, 0 failures (8 of them new) |
| `npm run check:ipc` | Mac mini | clean |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 67 test binaries, 0 failures |

The plan's rig check for 03-M5 is the Windows ABI bump, which landed earlier in
`3226c1e8`; this commit adds no Windows surface, so the rig run only confirms
the new crate does not break the Windows build. The rig's `master` stayed at
`c4d5038a`; the run used a detached worktree at `1237abb7`.

## What the tests actually pin

`crates/viewer-ffi/src/lib.rs`, nine tests:

| Test | What it proves |
|---|---|
| `the_mapper_applies_the_nintendo_swap` | a Switch pad's A/B and X/Y arrive swapped, so the platform layer does not have to know about it |
| `a_stick_inside_the_deadzone_reads_as_centred` | a small deflection becomes exactly zero, not a slow drift |
| `a_full_deflection_reaches_the_ends` | full deflection reaches ±32767 symmetrically, so the pad does not lean |
| `a_diagonal_stick_is_clamped_radially_not_per_axis` | a diagonal is scaled by its magnitude, so the corner is not reachable and the circle stays a circle |
| `the_default_layout_round_trips_through_json` | the layout crosses the boundary as the same camelCase JSON the Rust side stores |
| `a_layout_that_is_not_a_layout_is_an_error` | garbage from storage is an error the caller can catch, not a panic across the FFI |
| `a_placement_is_clamped_into_the_safe_area` | a control dragged off the edge comes back reachable |
| `a_pad_enters_game_mode_and_a_person_can_pin_desk` | a connected pad switches to Game; a person pinning Desk wins over it |
| `the_ten_second_rule_leaves_game_mode` | the pad leaving does not drop out of Game mode immediately |

`apple-client-core/Tests/OynaStreamCoreTests/ViewerFfiTests.swift`, eight tests,
the same behaviours called through the generated Swift bindings: the Nintendo
swap, the deadzone, a full trigger, the layout round trip, a bad layout throwing,
a clamped placement, the Desk pin, and the ten-second rule. They exist because a
binding that compiles is not a binding that works — the generated Swift is only
proven by calling it.

## Design notes worth keeping

- **A second static library, not a bigger core.** `crates/core-ffi` is the
  identity and pairing surface; a viewer that only wants the pad mapper should
  not link the pairing state machine. Both archives contain `oyna-protocol`, and
  the linker takes the first definition it finds, so the duplication costs
  archive size and nothing else. Checked by linking a C program against
  `liboyna_core_ffi.a` and `liboyna_viewer_ffi.a` together and calling into each.
- **`dummy.c` in `CViewerFfi`.** SwiftPM refuses a target with no source file,
  and the target is otherwise header-only (the generated header plus a module
  map). One empty translation unit satisfies it.
- **The generated header and module map are git-ignored.** They are build
  products of `macos-host/build.sh`, which now generates the viewer bindings
  beside the core's; committing them would let the two drift.
- **Nothing media-shaped crosses this boundary.** A session, its sockets and its
  decoder stay in the platform's own code. This crate is rules, not transport.
- **The platform layer normalises, the Rust layer decides.** A platform hands in
  its own API's values as `RawPadReport` and reads back a `PadSnapshot`; it never
  re-implements the deadzone, the swap or the ten-second rule.

## Still open

- **The Android half of 03-M5.** The same surface through JNI, so the Kotlin
  viewer calls the same Rust rules. The bindgen already emits Kotlin, so the
  remaining work is the JNI plumbing and the Gradle wiring.
- **06-M2..M6.** The Android and iPad overlays, the editor, the look area and
  haptics, and the accessibility pass — all of which can now call this crate.
