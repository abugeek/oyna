# Phase 3 physical controllers on the Apple viewers: 05-M2

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: `apple-client-core` gains the Apple half of physical controller input —
`GCController` → `GamepadReading` → the shared Rust mapping — and the iOS app
calls it. The Android (05-M3), WinUI (05-M4) and gyro (05-M5) halves are open.

## Commits

| Commit | Milestones |
|---|---|
| `3766e2de` | 05-M2 (the module, the FFI scheduler, the tests) |
| `53af2a41` | 05-M2 (the iOS app wiring, the iOS build) |
| `c5c2e76d` | the regenerated Xcode project |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 67 test binaries, 1044 tests, 0 failures |
| `cargo test -p oyna-viewer-ffi` | Mac mini | 16 tests, 0 failures |
| `swift build` | Mac mini, `apple-client-core` | succeeds |
| `swift test` | Mac mini, `apple-client-core` | 66 tests, 0 failures (14 of them new) |
| `bash ios-client/build.sh` | Mac mini, iOS simulator | `** BUILD SUCCEEDED **` |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 67 test binaries, 0 failures |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`3766e2de`.

**Not verified: the plan's rig check.** It asks for an Xbox pad and a DualSense
on the Mac and the iPad, with game input, rumble and two pads at once. No
controller was connected to the Mac during this session (`GCController
.controllers()` returned zero), so that pass is still owed. Everything below it
— the mapping, the frames, the scheduler, the rumble ttl — is covered by tests.

## What the tests actually pin

`crates/viewer-ffi/src/lib.rs`, seven new tests:

| Test | What it proves |
|---|---|
| `a_pad_attaches_once_and_announces_itself` | the attach frame is a real `PAD_ATTACH`, and a second attach for the same index sends nothing |
| `a_pad_name_is_cut_to_the_wire_limit_rather_than_refused` | a long controller name is truncated on a character boundary, not rejected |
| `a_snapshot_goes_out_on_a_change_and_then_every_fifty_milliseconds` | the keep-alive: due at once, quiet at 10 ms, repeated at 50 ms, and a change waits for the 1 ms coalesce |
| `a_report_for_a_pad_that_is_not_attached_is_dropped` | a report for an unknown pad never reaches the wire |
| `the_legacy_frame_carries_the_mapped_snapshot` | a Switch pad's bottom button arrives as B and leaves as A, and a full trigger is 255 in the 8-bit frame |
| `a_detach_announces_the_pad_and_stops_its_motors` | the detach frame, and that the motors go with the pad |
| `a_rumble_repeat_does_not_restart_the_motors_and_the_ttl_ends_them` | a repeated level is not re-driven, and a lost "stop" ends at the ttl |

`apple-client-core/Tests/OynaStreamCoreTests/ControllerInputTests.swift`,
fourteen tests:

| Test | What it proves |
|---|---|
| `everySharedVectorProducesTheSameSnapshot` | all 14 cases in `crates/viewer/tests/gamepad_vectors.json` through the Swift bindings, with the file's own tolerances |
| `anXboxPadReportsItsOwnFaceButtons` | the bottom button is A |
| `aSwitchPadsBottomButtonIsReportedAsB` | Apple's positional labels become the pad's own labels |
| `aSwitchPadsBottomButtonReachesTheHostAsA` | the two halves together: adapter reports B, mapper swaps to A |
| `aPlayStationPadKeepsItsOwnLayout` | a DualSense's cross is A |
| `aPadIsRecognisedFromTheStringsAppleGives` | DualSense, DualShock, Xbox, Switch Pro, Joy-Con, and an unknown pad as generic |
| `aPadIndexIsReusedWhenThePadGoesAway` | the lowest free index, so swapping controllers does not walk up the range |
| `aNinthPadIsRefused` | the eighth is the last |
| `aPadAttachesAndItsSnapshotsGoOut` | the whole path through the FFI: attach frame, neutral snapshot, keep-alive, a change, and the A bit on the wire |
| `aReportForAPadThatIsNotAttachedIsDropped` | the same rule as the Rust test, through the bindings |
| `aDetachAnnouncesThePadAndStopsItsMotors` | the detach frame and the freed index |
| `aRumbleRepeatDoesNotRestartTheMotorsAndTheTtlEndsThem` | the ttl rule through the bindings |
| `aRumblePacketIsDecoded` | OYN1 type 41, big-endian, and that another type is not a rumble |
| `aPadAssignPacketIsDecoded` | OYN1 type 40, including the refused slot |

## Design notes worth keeping

- **The scheduler crossed the FFI rather than being rewritten.** `PadScheduler`
  already decided when a snapshot goes out — on a change, and every 50 ms so a
  lost release heals. A Swift copy would be the fourth implementation of a rule
  that exists once, so `PadSessionHandle` carries it and returns the frames to
  send. The caller supplies the clock (`now_ms`), which is what makes the
  keep-alive testable without sleeping.
- **Apple labels the face buttons by position; the protocol wants the pad's own
  labels.** `buttonA` is always the bottom button, so a Switch pad's bottom
  button arrives as A. The adapter reports it as B and the mapper swaps it back,
  which keeps the Nintendo rule in one place. Doing the swap in Swift would have
  been the copy that drifts.
- **The Apple half is deliberately thin.** `ControllerInput` reads
  `GCController`, fills a `GamepadReading`, and hands it over. Everything else —
  the deadzone, the trigger threshold, the swap, the keep-alive, the rumble ttl
  — is Rust.
- **Selector-based notifications and timer.** A block observer is `@Sendable`
  and a `Notification` carrying a `GCController` is not, so the class uses
  `@objc` handlers on the main actor. Same for the 10 ms pump.
- **Rumble is one Core Haptics engine per grip.** The left grip is the large
  motor and the right the small one, which is the split an Xbox pad has. An Xbox
  pad on macOS has no `GCController.haptics` — Apple does not expose it — so it
  plays and does not rumble; the wire has no per-pad rumble flag yet, so the
  host is not told.
- **The frames go out on the TCP path.** The Apple viewer has no UDP input
  stream, so `due()` returns the legacy 13-byte `gamepad` frames, which carry
  8-bit triggers and drop the Guide, Share and paddle bits. That is the honest
  state, not a shortcut: the UDP path's sequence counter is shared with mouse
  and key events, and this handle does not own it.
- **The iOS build had to learn about the second archive.** `build-transport.sh`
  now builds `oyna-viewer-ffi` for the device and both simulator slices and
  lipos the simulator pair. The first `build.sh` run failed at link time, which
  is what caught it.

## Still open

- **The hardware pass.** An Xbox pad and a DualSense on the Mac and the iPad:
  game input, rumble, two pads at once. No controller was connected during this
  session.
- **05-M3 (Android), 05-M4 (WinUI), 05-M5 (gyro aiming).** The gyro mapper is
  already in `crates/viewer` and on the FFI; what is missing is the settings UI
  and the per-platform sensor plumbing.
- **The UDP input path for the Apple viewer.** Until it exists, pad snapshots
  lose the Guide and Share bits and the trigger resolution.
- **`preferredScreenEdgesDeferringSystemGestures`.** The plan asks for it so a
  Home or Share press is not eaten by the system; it is a view-controller
  property, so it belongs to the app's session screen rather than this module.
