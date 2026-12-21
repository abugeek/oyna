# Phase 3 foundations: 03-M1, 03-M2, 04-M1, 02-M1

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the hardware-free foundation of Phase 3 — the game input wire, the host's
pad slots and running-total relative input, and the Desk/Game rule table. No
viewer sends game input yet (03-M3), no ViGEmBus sink exists yet (04-M2), and no
viewer shows the mode switch yet (02-M3). Everything below is unit-tested; the
"rig check" column of the plans stays open for the milestones that need one.

## Commits

| Commit | Milestones |
|---|---|
| `67b69217` | 03-M1 |
| `b7691848` | 03-M2, 04-M1 |
| `565b21ab` | 02-M1 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 60 test binaries, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `cargo check --workspace --all-targets --exclude oyna-tauri` | rig `win-pc` (Windows 11 Pro, RTX 5070) | clean |
| `cargo clippy --workspace --all-targets --exclude oyna-tauri -- -D warnings` | rig `win-pc` | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 0 failures |
| `cargo check --manifest-path fuzz/Cargo.toml --bin input_batch --bin pad_messages` | Mac mini | clean |

The rig run used a `git archive` of the branch extracted to `D:/temp/oyna-phase3`,
so the rig's own checkout at `D:/projects/rust/oyna` was not touched. The temp
directory was removed afterwards.

`oyna-tauri` is excluded on the rig because its build script requires a packaged
`binaries\oyna-win-host-x86_64-pc-windows-msvc.exe` resource that a source
archive does not contain. That is a pre-existing packaging requirement, not a
result of this work.

## What the tests actually pin

**03-M1 — the wire.** Byte-pinned round trips for `InputEvent::Relative` (kind 4,
10-byte body) and `InputEvent::Gamepad` (kind 5, 17-byte body), for
`GamepadState`, `PadAttach`/`PadDetach`/`PadAssign`/`Rumble`, and for the
capability objects. Malformed-length rejects, an unassigned button bit, a name
length that runs past the payload, a non-UTF-8 name, a slot at or above the pad
cap, and trailing bytes are all refused. `udpInput` moved to version 2 and a
version 1 viewer still works, because the new kinds are additive.

**03-M2 / 04-M1 — the host.** A recording sink proves: the lowest free slot wins,
a second viewer gets slot 1 rather than slot 0, re-attaching keeps the slot, a
fifth pad is refused with `NoFreeSlot`, a sink that refuses is reported as
`UnsupportedKind`, a pad that stops sending is unplugged after 2 s, detaching a
viewer frees every slot it held, and rumble reaches only the viewer that owns the
pad (a non-zero command repeats every 100 ms, a stop is sent once). The input
pipeline proves: a repeated total injects nothing, a lost datagram loses no
motion, a total that wrapped `i32` still injects the right small delta, a delta
larger than `i16` is split into injector-sized steps, and a button change with
equal totals is still injected.

**02-M1 — the rule table.** A manual choice pins the mode and automatic sources
then move nothing; a pad enters game mode at once; leaving waits until both
sources have been gone for ten seconds; a source that returns cancels the clock;
clearing the pin follows the sources again, and with no source starts the clock;
a pinned desk mode ignores the clock entirely. The codec is byte-pinned and an
unknown mode or source byte is ignored rather than guessed at.

## Still open

- 03-M3 (viewer sender), 03-M4 (`ControllerOnly` permission), 03-M5 (FFI).
- 04-M2..M5 (ViGEmBus, rumble listener, driver detection, latency probe) — the
  Windows host still advertises no `gamepad` capability, so no viewer can attach
  a pad yet.
- 02-M2..M5 (host settings, viewer switch UI, the two automatic sources).
- Every "rig check" column in plans 02, 03 and 04.
