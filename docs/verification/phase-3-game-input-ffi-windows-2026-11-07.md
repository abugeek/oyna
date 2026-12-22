# Phase 3 game input FFI: 03-M5, the Windows half

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: `oyna-win-ffi` ABI 9 — the surface the WinUI shell needs to attach a pad,
send its snapshots, send pointer-locked motion, set the pointer sensitivity and
drive the Desk/Game switch. The Swift (UniFFI) and Android (JNI) halves of
03-M5 are not part of this change.

## Commit

| Commit | Milestones |
|---|---|
| `3226c1e8` | 03-M5 (Windows half) |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 64 test binaries, 1010 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `cargo test -p oyna-win-ffi` | rig (`win-pc`, Windows 11, RTX 5070) | 28 tests, 0 failures |
| `dotnet build Oyna.WinUI/Oyna.WinUI.csproj` | rig | succeeded, 0 warnings, 0 errors |

The rig run used a throwaway worktree at `D:/tmp/oyna-verify` on this branch,
with the rig's own `target/` reused. The rig's `master` was left where it was
found (`c4d5038a`) and the worktree was removed afterwards.

The plan's rig check for 03-M5 is empty ("—"): the milestone is the surface, and
what exercises it is 05-M4 (the WinUI controller) and 02-M3 (the switch UI).

## What the tests actually pin

**The ABI layout (`crates/oyna-win-ffi/tests/header_layout.rs`).** The header is
maintained by hand, so these assertions are the safe side of that trade.
`OynaSessionCallbacks` grew from 56 to 72 bytes; every offset is pinned, and the
ABI version is pinned at 9. A field reorder or a forgotten header edit fails
here rather than as a marshalling crash in WinUI.

**The new calls (`crates/oyna-win-ffi/tests/game_input_api.rs`).**

| Test | What it proves |
|---|---|
| `the_pad_calls_reject_a_null_session` | capability, attach, update and detach all take the error path on a null session, and the capability output is not written |
| `a_null_output_pointer_is_rejected_without_writing` | the capability, sensitivity and mode outputs are checked before anything is written |
| `the_relative_and_sensitivity_calls_reject_a_null_session` | the two hot-path calls are guarded like the rest |
| `the_mode_calls_reject_a_null_session` | `game_capability` reports 0 with no session; `set_mode` and `clear_mode_pin` report a bad argument |
| `an_unknown_mode_or_pad_kind_is_refused` | a bad enum is a bad argument even with no session, so the C# wrapper's validation and this one agree |
| `the_wire_values_are_the_ones_the_header_documents` | the pad kinds and mode values are pinned, and the pad kinds are checked against the protocol's own wire ids so a shell can pass a capability value straight through |

## Design notes worth keeping

- **The DLL owns the running total, not the shell.** The plan calls the call
  `relative_total`; it is `oyna_session_send_relative` and takes a delta. The
  total has to advance where the event is accepted, so a full input queue loses
  no motion — and a shell that kept its own total would apply the same motion
  twice the moment the two disagreed. One owner is the whole point of 03-M3's
  design, and the FFI must not undo it.
- **`on_rumble` and `on_mode` are in the ABI now, wired to null in WinUI.** The
  pad's motors are 05-M4 and the "Game mode" chip is 02-M3; carrying both
  callbacks here means neither needs another ABI bump, and a null callback is
  already the documented "not interested" value.
- **The ABI version is the launch check.** `AbiVersionExpected` is 9, so a stale
  `oyna_win_ffi.dll` beside the executable is caught with a message at startup
  instead of as a marshalling crash later.
- **Bad enums are checked before the session.** A shell that passes 99 for a
  mode gets `OYNA_ERROR_INVALID_ARGUMENT` whether or not it has a session, which
  is what makes the wrapper's own validation and the DLL's agree.

## Still open

- **The Swift half** (`host-ffi`/`core-ffi` UniFFI) and **the Android half**
  (JNI). Neither has a viewer FFI crate yet; `crates/core-ffi` is the pairing
  surface.
- 05-M4 (the WinUI controller: `Windows.Gaming.Input` → `update_pad`, rumble to
  the physical pad) and 02-M3 (the Desk/Game/Auto switch), which are what make
  the new calls do something a person can see.
