# 10 — Input over UDP, local cursor, and Wi-Fi tuning

Owner decision (2026-10-31): add these proven techniques to Phase 1.
Standard: [../../design/gpu-media-path.md](../../design/gpu-media-path.md).
Dependencies: 03-M3 (`crates/viewer`), 09-M5 (Rust Mac host), 03-M1 (`crates/protocol`).

## Goal

Clicks and keys never wait behind a lost TCP packet, the pointer moves with
zero network latency, and the Wi-Fi radio stops adding its own stutters.

**User-visible outcome:** on bad 2.4 GHz Wi-Fi the pointer still feels local,
typing never "sticks" for a fraction of a second, and the periodic small
freezes from background Wi-Fi scans disappear.

**Non-goals:** relative mouse / pointer lock for games (Phase 3); controllers;
QUIC (its datagrams would replace this channel later); changing the OPV2 video
fragment format (plan 11 does that).

## Current state (verified)

- Input (OPV1 type 4 mouse, type 5 key) travels only on the TLS/TCP control
  connection (`crates/windows-host/src/protocol.rs`, `src-tauri/src/stream_client.rs`
  `mouse_packet`/`key_packet`). One lost segment delays every later event by a
  TCP retransmission timeout (often ≥ 200 ms on Wi-Fi).
- OPV2 packet types: Video 1, Parity 2, Hello 3, HelloAck 4, Nack 5, Feedback 6,
  **LtrAck 7 (defined, unused anywhere)**, Ping 8, Pong 9, Audio 10
  (`crates/orchard-transport/src/packet.rs`); unknown types fail
  `TryFrom<u8>` with `UnknownType`, so new types must be negotiated first.
- The Mac host draws the cursor into the video (`Capturer.swift`:
  `configuration.showsCursor`); there is no cursor packet anywhere.
- DSCP AF41 (WMM video) is set with `IP_TOS` on the UDP socket
  (`sender.rs:59`, `set_tos_v4`); the test notes Windows does not honour plain
  `IP_TOS` (`sender.rs:1168`), so on Windows the marking is lost.
- No Wi-Fi media-streaming mode, no Android low-latency Wi-Fi lock, no ECN, no
  UDP send batching anywhere (repo-wide grep).

## Design

### A. Input over UDP with redundancy

- New OPV2 packet type **12 `Input`** (viewer → host) and **13 `InputAck`**
  (host → viewer), sealed with the session keys like every OPV2 datagram.
  Negotiated: the host lists `"udpInput": {"version": 1}` in its capabilities;
  until then input stays on TCP.
- Every input event gets a sequence number `u32` from one counter shared by both
  paths. `Input` payload: `count u8`, then events (`seq u32`, `kind u8`,
  body). Kinds: pointer absolute (`stream_id u8, x u16, y u16, buttons u8`),
  button (`stream_id u8, button u8, down u8`), scroll (`stream_id u8, dx i16,
  dy i16, precise u8`), key (`keysym u32, hid_usage u16, down u8`).
  `stream_id` is the display stream (plan 16; 0 = the hello stream);
  `hid_usage` is the physical key position (USB HID usage page 7; 0 = none),
  which the host uses instead of the keysym when layout sync is on (plan 06).
- **Redundancy:** each datagram carries all unacknowledged button/key/scroll
  events (window ≤ 64) plus only the newest pointer position (positions are
  idempotent; old ones are dropped). A loss is repaired by the next datagram,
  typically within 1–8 ms.
- **Ack:** the host sends `InputAck` (`highest_contiguous_seq u32`) at most
  every 5 ms while input flows.
- **Ordering:** the host applies events strictly in sequence order and
  deduplicates by `seq`. If a gap persists for 60 ms, the viewer has already
  sent the missing events on TCP as well (it mirrors any event unacknowledged
  after 40 ms onto the OPV1 TCP path with the same `seq` in a new OPV1 type 28
  `INPUT_SEQ` wrapper); whichever arrives first is applied.
- Pointer moves are coalesced to at most one per 1 ms; a datagram goes out as
  soon as an event arrives (no batching delay).
- Keys held when the session or focus ends are released by the host (existing
  `releaseAll`), keyed by `seq` so a late duplicate cannot re-press a key.

### B. Local cursor (hardware cursor on the viewer)

- Host stops drawing the cursor into the video when the viewer negotiated
  `"cursor": {"version": 1}`.
- **Shape:** new OPV1 type **27 `CURSOR_SHAPE`** (TCP, reliable):
  `shape_id u32, hotspot_x u16, hotspot_y u16, width u16, height u16,
  scale_percent u16, flags u8, x u16, y u16, BGRA premultiplied pixels`
  (≤ 256×256). Flag bit 0 = position-only update (no pixels; used only when UDP
  is unavailable); bit 1 = visible. Shapes are cached by `shape_id` on the
  viewer; the host sends a shape once per session.
  - Mac host: `NSCursor.currentSystem` polled at 60 Hz on the main thread,
    compared by object identity before any pixel work; image read once per new
    cursor. Windows host: Desktop Duplication pointer shape
    (`GetFramePointerShape`) which the OS already provides with each frame.
- **Position/visibility:** new OPV2 type **14 `Cursor`** (host → viewer,
  unreliable, latest wins): `stream_id u8, shape_id u32, x u16, y u16, visible u8`, sent only
  when the host-side cursor changes in a way the viewer did not cause (an app
  warps the pointer, the cursor hides while typing, shape changes).
- **Viewer:** while the session window has the pointer and control, the
  viewer sets the **operating system's cursor** to the host shape
  (`CreateIconIndirect` + `SetCursor`/`InputCursor` in WinUI), so the GPU's
  hardware cursor plane draws it at the local mouse position with zero
  network delay and no composition. When the host moves the cursor itself, the
  viewer follows (`SetCursorPos` only while in control). View-only sessions
  draw the host position instead.

### C. Wi-Fi and network tuning (host and viewer, Windows and Mac; Android later)

| Technique | Platform | How | Notes |
|---|---|---|---|
| Media streaming mode (stops background scans during a session) | Windows | `WlanOpenHandle` + `WlanSetInterface(wlan_intf_opcode_media_streaming_mode, TRUE)` on every Wi-Fi interface while a session runs; closing the handle restores it | No admin needed; used by Moonlight |
| WMM/DSCP marking that Windows honours | Windows | qWAVE: `QOSCreateHandle`, `QOSAddSocketToFlow(..., QOSTrafficTypeAudioVideo, QOS_NON_ADAPTIVE_FLOW)` for video/audio/input sockets | Spike N1 confirms what reaches the air |
| DSCP | macOS | `IP_TOS` already accepted; keep AF41 for video, EF for input/audio | |
| AWDL stutter (AirDrop/Sidecar radio hopping) | macOS | Detect `awdl0` up plus periodic 100–200 ms spikes; offer an opt-in "Reduce Wi-Fi stutter during sessions" toggle that the plan 02 privileged daemon applies (`awdl0` down while a session runs, restored after) | Disables AirDrop/Sidecar during sessions; always opt-in, explained |
| ECN / L4S | Windows, macOS | Send ECT(1) in the IP header; read CE marks on receive (`IP_RECVTOS`/`recvmsg` on macOS, `WSARecvMsg` with ECN on Windows); CE fraction goes into the receiver report and the ABR treats it as early congestion | Harmless where unsupported (marks bleached); Spike N2 |
| UDP send batching | Windows | USO (`UDP_SEND_MSG_SIZE`), runtime-detected (Windows 11; Windows 10 22H2 falls back to per-datagram sends): one send of up to 64 KB, segmented by the NIC/stack, pacer releases a burst per tick | Fallback per-datagram sends |
| UDP send batching | macOS | No public segmentation offload; per-datagram `sendto` from a pooled ring on a high-priority thread | Honest limit |
| Receive coalescing | Windows | URO (`UDP_RECV_MAX_COALESCED_SIZE`) | |
| Precise pacing timers | Windows | `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` | |
| Low-latency Wi-Fi lock | Android | `WifiManager.createWifiLock(WIFI_MODE_FULL_LOW_LATENCY)` during sessions | Small Kotlin change; M6 optional in Phase 1 |

### Failure and recovery

- UDP blocked → `udpInput` unused, TCP input as today; cursor shapes still
  work (TCP), positions fall back to OPV1 type 27 position-only updates (flag bit 0) at ≤ 30 Hz.
- qWAVE or WLAN API unavailable (no Wi-Fi, Server SKU) → logged once, skipped.
- ECN bleached → no CE marks ever; ABR unchanged.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| N1 | Spike: which DSCP/WMM marking reaches the air on Windows (plain `IP_TOS` vs qWAVE) and macOS; effect of media streaming mode on latency spikes | n/a | Monitor-mode capture or AP stats; ping spikes over 10 min with/without |
| N2 | Spike: ECT(1) survives the home router and the Mac/Windows stacks; CE marks readable | n/a | Record |
| M1 | `crates/protocol` + `crates/orchard-transport`: OPV2 types 12/13/14, OPV1 types 27/28, capabilities `udpInput`, `cursor`; codecs + golden vectors | Unit: encode/decode, redundancy window, ordering/dedup across UDP+TCP, gap timeout | n/a |
| M2 | Host (`crates/host`) applies UDP input with ordering/dedup and acks; viewer (`crates/viewer`) sends with redundancy and TCP mirroring | Unit with simulated 3%/10% loss and reordering: no lost or duplicated key, order kept | Typing test under `clumsy` 3% loss: no stuck keys, input latency p95 vs TCP |
| M3 | Local cursor: Mac (`NSCursor.currentSystem`) and Windows (duplication pointer shape) hosts; WinUI hardware cursor; host cursor warps | Unit: shape cache, hotspot/scale math | Pointer latency measured with a high-speed camera ≈ local; text I-beam/resize cursors correct |
| M4 | Windows: media streaming mode + qWAVE; Mac: DSCP EF/AF41; AWDL detection + opt-in toggle via the plan 02 daemon | Unit: lifecycle (enabled only during sessions, restored after) | 10 min session on 2.4 GHz: spike count and p95 latency before/after |
| M5 | ECN (if N2 passed) into receiver reports and ABR; Windows USO/URO + high-resolution pacing timer | ABR unit tests with CE input; sender batching tests | CPU of the sender thread and pacing jitter before/after |
| M6 (optional) | Android low-latency Wi-Fi lock in host and viewer | n/a | Honor 2.4 GHz session spikes before/after |

## File map

New: `crates/protocol/src/{input.rs, cursor.rs}`; `crates/orchard-transport/src/{input.rs, ecn.rs, batch_windows.rs}`;
`crates/host/src/{input_udp.rs, cursor.rs}`; `crates/host-macos/src/{cursor.rs, wifi.rs}`;
`crates/windows-host/src/{cursor.rs}`; `crates/viewer/src/{input_udp.rs, cursor.rs, wifi_windows.rs, qos_windows.rs}`;
`macos-host/App/Sources/Privileged/AwdlControl.swift`; `docs/verification/phase-1-spike-wifi-marking.md`, `phase-1-spike-ecn.md`.

Modified: `crates/orchard-transport/src/{packet.rs, sender.rs, receiver.rs, abr.rs}`;
`crates/host/src/{session.rs, capabilities.rs}`; `crates/viewer/src/*`;
`windows-app/.../SessionWindow.xaml.cs` (cursor); `android-client/.../ScreenHostService.kt`,
`StreamClient.kt` (M6).

## Test plan

- Unit and loss simulation as listed; `cargo test --workspace --exclude orchardpane-tauri`.
- Hardware: Windows PC ↔ Mac mini on Ethernet, 5 GHz, real 2.4 GHz and
  `clumsy` 3%/10% loss.
- Measure: input-to-photon for clicks (photodiode) under loss; pointer
  latency (camera); latency spikes per 10 min; sender CPU.

## Compatibility and rollback

All new types are gated by capabilities; older peers keep TCP input and the
in-video cursor. OPV2 types 12–14 and OPV1 types 27–28 are new numbers, nothing
existing changes. Rollback: host stops advertising `udpInput`/`cursor`; Wi-Fi
tuning has per-feature toggles in settings.

## Risks

- Ordering bugs could reorder key down/up → strict sequence application,
  loss/reorder simulation tests, release-all on gaps longer than 1 s.
- Hardware cursor shape differs from what apps draw (custom cursors) →
  shapes come from the OS cursor, which is what the person sees on the Mac.
- AWDL toggle surprises people → opt-in, explained, restored after every session.

## Open questions / decisions for the user

None beyond the owner's decision to include this work.
