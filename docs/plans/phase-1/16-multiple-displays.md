# 16 — One window per host display

Owner decision (2026-10-31): a session can open each of the Mac's displays in
its own native window on Windows, over one connection. Several *virtual*
displays (one per Windows monitor) stay a later feature.
Standard: [../../design/gpu-media-path.md](../../design/gpu-media-path.md).
Dependencies: 09-M5 (Rust Mac host), 03-M7 (session window), 04-M3
(presenter instances), 10-M1 (input format), 03-M1 (protocol).

## Goal

A Mac with two displays (or a display plus the virtual display) shows each in
its own Windows window; drag them to any monitor; the pointer and keyboard work
in whichever window has focus.

**Non-goals:** several virtual displays matched to several Windows monitors
(later); spanning one window across displays; more than 4 streams.

## Current state (verified)

One stream per session: the OPV1 hello negotiates one display; control 22
`selectDisplay` switches it (`Server.swift`, capabilities `displays` list);
OPV2 has one `session_id` per session; mouse packets carry coordinates relative
to the selected display.

## Design

### Protocol (capability `multiDisplay: {"version": 1, "max": 4}`)

- Stream 0 is the existing hello stream; nothing changes for it.
- OPV1 type **31 `STREAM_OPEN`** (viewer → host): `stream_id u8 (1–3)`,
  `display_id u32`, `width u16`, `height u16`, `fps u16`, `bitrate_kbps u32`,
  `codec_mask u8`, `udp_port u16`.
- OPV1 type **32 `STREAM_ACK`** (host → viewer): `stream_id u8`, `status u8`,
  `codec u8`, `width u16`, `height u16`, `opv2_session_id u32`.
- OPV1 type **33 `STREAM_CLOSE`** (either): `stream_id u8`, `reason u8`.
- **Keys per stream:** each stream's OPV2 keys come from the session's TLS
  exporter through HKDF with the label `"orchardpane opv2 stream" || stream_id`,
  so no two streams ever share a key and nonce space (plan 13 rule 2).
- **Input and cursor carry the stream:** plan 10's pointer, scroll and cursor
  messages include `stream_id u8` (part of their version 1; not built yet).
  Legacy OPV1 mouse packets (type 4) always mean stream 0.
- NACK, feedback and LTR acks are per OPV2 session, so they already separate.

### Host (`crates/host`, Mac backend first)

- One capture + encoder + sender per stream (one `SCStream` and one
  `VTCompressionSession` per display); every stream follows the media-path rules.
- **Shared link budget:** the ABR splits the target bitrate across streams:
  the focused window's stream gets the full rate and fps; other streams drop
  to ≤ 30 fps and a reduced share, and to idle-only refinement when their
  window is minimised. The viewer reports focus with a control message.
- Permissions apply per session, so all streams share the device's permissions.

### Viewer (`crates/viewer`, WinUI)

- Session pill: "Open another display" lists the host's displays; each opens a
  new native session window with its own presenter (plan 04 instances).
- Closing a display window closes that stream; closing the last window ends
  the session.
- Window placement is remembered per host display.

### Failure and recovery

- A display disappears on the host (unplugged) → `STREAM_CLOSE(reason=gone)`;
  the window shows "Display disconnected" and closes after 5 s.
- Link too weak for several streams → background streams pause first.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| MD1 | Types 31–33, `multiDisplay` capability, per-stream HKDF keys, `stream_id` in plan 10 input/cursor | Protocol vectors; keys differ per stream and match on both ends | n/a |
| MD2 | Host: several capture/encode/send pipelines, shared ABR budget, focus control | Engine tests with fake backends: open/close, budget split | Mac mini with display + virtual display: two streams |
| MD3 | WinUI: open another display, per-window presenters, focus reporting, placement memory | Window lifetime tests | Two windows on two Windows monitors, pointer and keys in each; `MediaPathStats` per stream |

## File map

New: `crates/protocol/src/streams.rs`; `crates/host/src/streams.rs`;
`crates/viewer/src/streams.rs`; `windows-app/.../Views/DisplayPicker.xaml(.cs)`.

Modified: `crates/orchard-transport/src/crypto.rs` (per-stream key derivation);
`crates/host/src/{session.rs, capabilities.rs}`; plan 10 message layouts
(`stream_id`); `crates/viewer/src/*`; `windows-app/.../SessionWindow.xaml.cs`.

## Compatibility and rollback

Stream 0 is today's session; extra streams exist only after `multiDisplay`.
Rollback: the host stops advertising it.
