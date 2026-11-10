# Phase 3 viewer mode switch on iOS: 02-M3 (iOS half)

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the iPad and iPhone show the Desk/Game/Auto switch, driven by the shared
rule table rather than a second copy of it. The Mac and Android halves of 02-M3
are open; the WinUI half landed earlier in `86708fd1`.

## Commit

| Commit | Milestones |
|---|---|
| `f03de454` | 02-M3 (iOS) |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `swift build` | Mac mini, `apple-client-core` | succeeds |
| `swift test` | Mac mini, `apple-client-core` | 71 tests, 0 failures (5 of them new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The plan's rig check for 02-M3 is "manual switch on each viewer", which needs a
live session and a person to press it. That is owed.

## What the tests actually pin

`apple-client-core/Tests/OynaStreamCoreTests/ModeCommandTests.swift`, five tests:

| Test | What it proves |
|---|---|
| `aModeCommandPacksItsTwoBytesIntoTheControlValue` | mode in the low byte and source above, which is what the Rust `SetMode::to_control` writes |
| `aModeCommandRoundTripsThroughItsPacket` | a control 28 with a five-byte payload survives the round trip |
| `aControlThatIsNotASetModeIsNotOne` | control 20 is not read as "desk, manual", and neither is a key packet with the same bytes |
| `anUnknownModeOrSourceIsIgnored` | a value this build does not know is dropped rather than guessed at |
| `theHostCapabilityGatesTheSwitch` | `game` absent means no switch; `{"version":1}` means one |

The rule table itself is pinned in `crates/viewer-ffi` and exercised through the
bindings in `ViewerFfiTests`; this record does not duplicate it.

## Design notes worth keeping

- **The viewer runs the same table as the host.** `ModePolicyHandle` is the
  shared `ModePolicy` across the FFI, so the pin, the automatic sources and the
  ten-second rule are one implementation. A Swift copy would be the second place
  the rule lives, and the one that would drift.
- **The viewer sends only what the table decided.** A request that the table
  refuses — an automatic source while pinned — sends nothing, so the two ends
  cannot flap at each other.
- **The viewer applies the host's confirmation, not its own request.** `mode` is
  set from what comes back, so both ends switch on the same frame boundary.
- **The capability gates everything.** Without `game` the switch is hidden and
  no `SET_MODE` is sent. A command nothing would answer is worse than no
  command, and a hidden switch is honest about a host that cannot do it.
- **One compact icon, not a segmented control.** The capsule already has five
  controls; the plan asks for a compact icon on a phone. "Auto" is the absence
  of a pin, so it is an action in the menu rather than a third segment — a
  segment would imply the pin is a value the mode can hold.
- **The chip has an Undo.** An automatic switch is never something that happened
  without a way back, which is the plan's requirement and the reason the chip
  exists rather than a silent change.
- **The ten-second rule needs a clock and nothing else.** Entering game mode is
  immediate; only leaving it waits, so the timer runs once a second and does
  nothing the rest of the time.

## Still open

- **The rig check.** A manual switch on the iPad in a live session, and a pad
  attaching to confirm the automatic path.
- **02-M3 on the Mac and Android.** The Mac viewer and the Android app have no
  switch yet.
- **The host's half of the settings.** A mode switch now reconfigures the
  encoder (02-M2), but the policy intent, the presentation mode and the audio
  frame size are still to wire.
