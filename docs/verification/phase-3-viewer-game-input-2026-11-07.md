# Phase 3 viewer game input: 03-M3

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the viewer half of the game input wire — pad snapshots and their send
schedule, rumble in with a ttl, and pointer-locked motion as a running total.
The host half (03-M2, 04-M1) was already merged and is unchanged by this work.

## Commit

| Commit | Milestones |
|---|---|
| `3f8c0e66` | 03-M3 |

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 61 test binaries, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |

The rig (`win-pc`, Windows 11, RTX 5070) was not run for this milestone: nothing
in it is Windows-specific, and the platform builds it touches are the viewer
crates, which the workspace check above covers. The rig check stays open in the
plan's table until 04-M2 gives the Windows host a real sink.

## What the tests actually pin

**The schedule (fake clock, `crates/viewer/src/gamepad.rs`).** A new pad is due
at once and then only on a change; a change waits out the 1 ms coalescing
window; an unchanged state is repeated at 50 ms and not at 49 ms; 100 ms of
1 kHz reports costs between 90 and 100 snapshots, not 1000; two pads are
scheduled independently; an index at or above the viewer cap is refused and a
repeat attach keeps the pad; a snapshot for an unattached pad is refused; a
resume re-attaches every pad and forces one snapshot each.

**Rumble (same file).** A command drives the motors, a repeat of the same level
extends the ttl without re-driving them, a changed level is driven again, a stop
is sent once, a zero ttl is a stop, and two pads never share a motor. The ttl
expiry is what ends a motor whose "stop" was lost.

**The queue (`crates/viewer/src/input_udp.rs`).** A relative total replaces
every outstanding one for its stream while the sequence stays contiguous; a
repeated total costs no sequence; a click at an unchanged total is still
injected and is never replaceable, so a later move cannot replace it away; a
pad snapshot replaces the older one for that pad only and leaves another pad's
snapshot alone; a pad snapshot is mirrored on OYN1 28 like any other event; the
control opener opens a sealed rumble command and refuses a tampered one, and a
rumble datagram is not an ack.

**End to end, against the real host engine (`crates/viewer/tests/gamepad.rs`).**
The host's slot map, keep-alive expiry and rumble routing are `crates/host`'s
own code; only the driver edge is a recorder
(`support::RecordingGamepads`), so what the tests assert on is what a game
would see.

| Test | What it proves |
|---|---|
| `a_pad_attaches_updates_and_detaches_on_the_host` | `PAD_ATTACH` reaches the host with the name and kind, a snapshot lands on player slot 0 with the right buttons, the keep-alive repeats it, `PAD_DETACH` unplugs it, and a second detach is a no-op |
| `a_snapshot_for_an_unattached_pad_is_refused` | a snapshot for a pad the host never heard of is dropped locally, not sent |
| `rumble_reaches_the_viewer_once_per_level_and_stops_on_a_stop` | the game's rumble reaches `SessionSink::on_rumble`, the host's 100 ms repeats do not re-drive the motors, and a stop is passed on |
| `detaching_a_pad_stops_its_motors` | a pad that goes away never keeps buzzing |
| `pointer_locked_motion_arrives_as_the_difference_of_the_totals` | three moves arrive as three deltas, not as the running total |
| `a_click_inside_pointer_lock_is_injected_even_without_motion` | a press and a release at an unchanged total both reach the injector |

## Design notes worth keeping

- **Two counters, one path each.** The sequenced path carries totals (kind 4)
  and the legacy path carries deltas (OYN1 type 4 action 4), and the host
  applies each on its own. The viewer's total starts at zero with the link,
  which is also where the host's per-stream total starts, so a link that
  switches paths never applies the same motion twice. A relative request that
  is still queued when the UDP path is given up is dropped rather than sent as
  a delta: the outstanding window was already mirrored on OYN1 28, and sending
  a total as a delta would replay the whole session's motion.
- **The counter advances where the event is accepted**, not where it is queued,
  so a full input queue loses no motion: the next event carries the newer total.
- **A mask change is never replaceable.** The host injects a mask change with a
  zero delta, so a click at an unchanged total lands without moving the cursor,
  and the newest-total replacement cannot swallow it.
- **The pad task is per link.** A resume is a new host session with an empty
  slot map, so the task repeats `PAD_ATTACH` for every pad the viewer still
  holds and forces one snapshot each. With no pad attached and no motor running
  it sleeps on a notify, so an idle session costs no wake-ups.

## Still open

- 03-M4 (`ControllerOnly` permission and approval role) and 03-M5 (FFI:
  `oyna-win-ffi`, `host-ffi`/`core-ffi`, JNI).
- 04-M2..M5: the Windows host still advertises no `gamepad` capability, so no
  viewer can attach a pad on a real host yet. The end-to-end tests above use a
  recording sink in place of ViGEmBus.
- 05-M1: mapping a platform's controller to `GamepadState` (and gyro) is not
  built, so no shell calls `attach_pad` yet.
- Every "rig check" column in plans 02, 03 and 04.
