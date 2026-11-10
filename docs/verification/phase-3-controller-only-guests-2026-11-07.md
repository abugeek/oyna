# Phase 3 controller-only guests: 03-M4

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: a second person joins a session to play and cannot drive the desktop.
The role travels in the viewer's hello, so it works for a trusted device and for
a one-off guest alike, and the host enforces it per event rather than per
message.

## Commit

| Commit | Milestones |
|---|---|
| `117ddac1` | 03-M4 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 61 test binaries, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

Nothing here is Windows-specific: the change is in `crates/protocol` (the hello
flag and the capability), `crates/host` (the permission table, the batch filter
and the prompt) and `crates/viewer` (the connect request). The rig check stays
open with the rest of plan 03 until 04-M2 gives the Windows host a real sink.

## What the tests actually pin

**The permission table (`crates/host/src/permissions.rs`).** The table gained a
seventh column, `WITH_CONTROL_OR_CONTROLLER`. `GamepadInput`, `InputBatch` and
`UdpInput` are allowed in it; pointer, relative, scroll, key, clipboard, files,
audio, display and bitrate are not. The matrix test walks every action against
every role, so a new action cannot be added without deciding what a
controller-only guest may do with it.

**The batch filter (`crates/host/src/session.rs`).** A batch is one message but
many actions, so allowing the batch is what lets a pad snapshot through and the
per-event check is what keeps a click inside the same batch from being applied.
The sequencer still advances through a dropped event, so the next batch's
sequence stays contiguous and the host does not see a gap it would have to
resynchronise.

| Test | What it proves |
|---|---|
| `a_controller_only_guest_injects_its_pad_and_not_its_click` | one batch carrying a pad snapshot and a click applies the snapshot and drops the click; the sequence still advances |
| `a_viewer_with_control_still_applies_every_event_in_a_batch` | the same batch from a viewer with control applies both, so the filter is the role and not the batch shape |
| `a_controller_only_guest_plays_and_cannot_touch_the_desktop` (`crates/viewer/tests/gamepad.rs`) | end to end against the real host engine: the guest attaches a pad, its snapshots reach the recording sink, and its pointer and key events never arrive |

## Design notes worth keeping

- **The role is in the hello, not in the pairing.** A one-off guest has no
  stored device record to hang a permission on, so the flag has to travel with
  the connection. `HelloFlags::CONTROLLER_ONLY` is bit 7 and
  `Hello::is_controller_only()` is the only reader.
- **The one-off path reads the hello before prompting.** `admit_and_serve_with_continuity`
  gained a `hello: Option<Hello>` parameter so the prompter can ask
  `ask_controller_guest` instead of the full-access question. Nine call sites
  were updated; the trusted-device path already had the hello.
- **`ConnectRequest::controller_only` is the viewer's side of the same flag**, so
  a shell that offers "join to play" sets one field and the rest follows.

## Still open

- 03-M5 (FFI: `oyna-win-ffi` ABI bump, `host-ffi`/`core-ffi` UniFFI, JNI) — no
  shell can ask for the role yet.
- 02-M4 (viewer `ControllerConnected` source) depends on 05-M1, which is now
  merged, so it is unblocked.
- Every "rig check" column in plans 02, 03 and 04.
