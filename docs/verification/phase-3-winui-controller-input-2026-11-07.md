# Phase 3 WinUI controller input: 05-M4

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Windows viewer's controller input. Plug a pad into the machine
running WinUI and it plays on the host, with rumble back to the pad. The shared
mapping (05-M1) and the FFI surface (03-M5, Windows half) were already merged.

## Commit

| Commit | Milestones |
|---|---|
| `b21839c0` | 05-M4 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 64 test binaries, 1010 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj` | rig (`win-pc`, Windows 11, RTX 5070) | succeeded, 0 warnings, 0 errors |
| `dotnet test Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj` | rig | 6 tests, 0 failures |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this branch;
the rig's `master` was left where it was found (`c4d5038a`) and the worktree was
removed afterwards.

The plan's rig check ("Xbox + PS pads on the Windows viewer") is still open: it
needs a person at the machine with a pad in hand. What is verified here is that
the code compiles, that the conversion rules are right, and that the ABI the
shell calls is the one the DLL exports.

## What the tests actually pin

`windows-app/Oyna.WinUI.Tests/ControllerMappingTests.cs`, six tests. The mapping
itself is **not** re-implemented in C#: the DLL applies the radial deadzone, the
trigger threshold and the Nintendo A/B swap, and
`crates/viewer/tests/gamepad_vectors.json` pins those. What is tested here is
the conversion from what Windows reports to the shape the DLL takes.

| Test | What it proves |
|---|---|
| `A_stick_axis_is_clamped_and_a_nan_becomes_centre` | a hair past the range is clamped, a NaN becomes centre rather than poisoning the DLL's totals, and the exact bounds survive so a full deflection stays full |
| `A_trigger_is_clamped_and_a_nan_becomes_zero` | the same for a trigger, whose range is `0..=1` |
| `A_reading_carries_every_axis_through_the_clamp` | one full reading, with the buttons passed through untouched |
| `The_button_bits_are_the_protocols` | every bit pinned against `crates/protocol/src/gamepad.rs`; a shell that sent a different layout would press the wrong button on the host |
| `The_pad_kinds_are_the_dlls` | the kinds pinned against `OYNA_PAD_KIND_*` in `oyna_win_ffi.h` |
| `A_neutral_reading_is_all_zero` | a pad at rest sends nothing |

## Design notes worth keeping

- **The mapping is not duplicated.** `ControllerMapping` normalises and stops;
  the DLL maps. That is what keeps four platforms feeling the same, and it is
  why the C# tests cover the conversion rather than the vectors.
- **`Gamepad` reports the Xbox layout, so the kind is Xbox by construction.**
  The physical bottom button is `GamepadButtons.A` whatever the pad's own labels
  say, so sending `PAD_A` is right for a DualSense or a Switch Pro too. A pad's
  real kind — for the label a person sees — needs `RawGameController`, which is
  a follow-up; the plan lists it, and it is not needed for correct input.
- **Polling at 4 ms, not events.** `Gamepad.GetCurrentReading` is the only way
  to read a pad, and 4 ms is well above the 125 Hz an Xbox pad reports at, so no
  report is missed and the DLL's coalescing sees a steady stream.
- **The lowest free pad index.** A pad that reconnects after a battery change
  gets its slot back when nothing else took it, which is what keeps "Player 2"
  stable.
- **Rumble is written from the polling thread.** `Gamepad.Vibration` is safe to
  set from any thread, and a rumble that waited for the dispatcher would arrive
  late. A pad that vanished between the lookup and the write is caught and
  logged rather than thrown.
- **Dispose detaches every pad.** The host must never keep a button held for a
  viewer that closed its window; the DLL's keep-alive would eventually expire
  them, but a second of a stuck button is a second too long.

## Still open

- The plan's rig check: an Xbox pad and a PS pad on the Windows viewer.
- `RawGameController` for a pad's real kind and name, so the host's device list
  says "DualSense" instead of "Controller".
- 05-M5 (gyro aiming, which needs a DualSense and a settings UI) and 05-M6
  (controller latency in the 13-M0 harness).
- 02-M3 (the Desk/Game/Auto switch), which is what shows the mode the first pad
  now enters.
