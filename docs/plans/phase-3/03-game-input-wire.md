# 03 — Game input wire: relative motion, gamepad, rumble, pad lifecycle

Decisions: P1 (game input over UDP, running totals), P2 (lifecycle and rumble),
P3 (controller-only guests). Builds on Phase 1 plan 10 (UDP input, seq, acks,
TCP mirroring through OYN1 type 28 `INPUT_SEQ`).

## Goal

Every game input reaches the host over UDP with loss repaired by the next
datagram, and rumble comes back the same way, with TCP as a working fallback.

**User-visible outcome:** aiming and controller input stay smooth on Wi-Fi with
loss; a pad never gets "stuck" on a button or keeps buzzing after a dropout.

**Non-goals:** motion/gyro on the wire (G5: gyro is mapped on the viewer);
DualSense features; more than 4 pads per host.

## Current state (verified)

- `crates/protocol/src/input_udp.rs`: `InputEvent::{Pointer, Button, Scroll, Key}`
  (kinds 0–3), batch ≤ 64 events, `InputAck`, `UdpInputCapability { version: 1 }`.
- Relative mouse: OYN1 type 4 action 4 (signed `i16` deltas), TCP only.
- Gamepad: OYN1 type 16, 13 bytes, TCP only; host logs it
  (`crates/host/src/session.rs:1124`). No attach/detach, no rumble.
- OYN2 types 1–10, 12–15 used (`crates/oyna-transport/src/packet.rs`).

## Design

### New UDP input kinds (`udpInput` version 2)

| Kind | Name | Body | Redundancy rule |
|---|---|---|---|
| 4 | `Relative` | `stream u8, total_dx i32, total_dy i32, buttons u8` | latest only (idempotent) |
| 5 | `Gamepad` | `pad u8, buttons u32, lt u16, rt u16, lx i16, ly i16, rx i16, ry i16` | latest per pad (idempotent) |

- **Running totals.** The viewer keeps `total_dx/total_dy` (wrapping `i32`)
  since the session started; the host keeps `last_applied` per stream and
  injects `total.wrapping_sub(last_applied)` split into `i16`-sized
  `SendInput` steps. Lost datagrams lose nothing; duplicates and reorders
  inject nothing (the host ignores a total whose `seq` is older than the last
  applied). Button changes inside `Relative` also go as `Button` events so a
  click is never lost when the totals are equal.
- **Gamepad state** is a full snapshot. Button bit layout follows XInput
  (`XINPUT_GAMEPAD_*`, 16 low bits) plus bit 16 Guide, 17 Share, 18–21 paddles.
  Triggers are 16-bit on the wire (`0..=65535`) and scaled to 8-bit for
  Xbox 360. Sticks use XInput's signed range, Y up.
- **Send rate.** A snapshot goes out on every change, plus a keep-alive of the
  current state every 50 ms per attached pad (so a lost "release" heals within
  50 ms and the host can detect a dead viewer). At most one snapshot per pad per
  1 ms (high-rate controllers report at 1 kHz).
- **TCP fallback.** Unacked button/key/gamepad changes older than 40 ms are
  mirrored to TCP as today. The legacy OYN1 type 16 keeps working for old
  viewers; type 4 action 4 likewise.

### Pad lifecycle (OYN1, TCP, reliable)

| Type | Name | Body | Notes |
|---|---|---|---|
| 38 | `PAD_ATTACH` | `pad u8, kind u8 (0 xbox, 1 playstation, 2 switch, 3 generic, 4 touch), name len u8 + UTF-8 ≤ 64` | `pad` is viewer-local (0–7) |
| 39 | `PAD_DETACH` | `pad u8` | host unplugs the virtual pad |
| 40 | `PAD_ASSIGN` | `pad u8, slot u8 (0–3, 255 = refused), reason u8` | host → viewer; slot = player number |
| 41 | `RUMBLE` | same body as OYN2 `Rumble` | TCP fallback only |

The host maps `(viewer, pad)` → slot. Slots are freed on detach, on session end,
and after 2 s without a keep-alive.

### Rumble (OYN2 type 16, host → viewer)

`pad u8, low u16, high u16, ttl_ms u16`. Sent on every change and repeated
every 100 ms while non-zero; `ttl_ms` = 250. The viewer stops the motors when
`ttl_ms` passes without a refresh, so a lost "stop" ends within 250 ms. Sealed
like every OYN2 datagram.

### Controller-only guests (P3)

- New permission level in `crates/host/src/permissions.rs`:
  **`ControllerOnly`** — allows `GamepadInput` and the pad lifecycle; denies
  pointer, key, clipboard, files, touch, pen.
- A viewer joining a session that already has a controller asks with
  `ApprovalRequest` + `"role": "controller"`; the host's approval sheet says
  "<device> wants to join with a controller". Guests still receive video/audio
  (they need the picture to play).
- Trusted devices can be marked "always allow as controller" in the device list.

### Capabilities

- Host: `"udpInput": {"version": 2}`, `"gamepad": {"version": 1, "maxPads": 4,
  "kinds": ["xbox360"]}`.
- Viewer: `"gamepad": {"version": 1}`, `"rumble": true|false`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Kinds 4/5 in `input_udp.rs`, OYN1 38–41 in `header.rs`, OYN2 16 in `packet.rs`, capability structs | encode/decode round trips, malformed-length rejects, test vectors in `crates/oyna-transport/tests/vectors`, fuzz targets extended | — |
| M2 | `crates/host`: running-total relative apply, gamepad snapshots → `GamepadSink`, slot map, keep-alive timeout, rumble out | recording-sink tests: loss, duplicate, reorder, `i32` wrap, 2 s timeout frees slot, 5th pad refused | — |
| M3 | `crates/viewer`: totals counter, pad state, send scheduler (change + 50 ms keep-alive + 1 ms coalesce), TCP mirror, rumble in with ttl | unit tests with a fake clock; ttl expiry stops rumble | — |
| M4 | `ControllerOnly` permission + approval role | permission table tests; approval flow test | second phone joins as controller, its taps do nothing on the desktop |
| M5 | FFI: `oyna-win-ffi` (ABI bump), `host-ffi`/`core-ffi` UniFFI for Swift, JNI for Android: `pad_attach/update/detach`, `relative_total`, rumble callback | FFI smoke tests per platform | — |

## Failure and recovery

- UDP blocked → everything on TCP (types 4, 16, 38–41); rumble via type 41.
- Viewer dies with a button held → keep-alive stops → host releases the pad
  state after 2 s and unplugs it.
- Host restarts → viewer resends `PAD_ATTACH` for every pad on reconnect/resume.
