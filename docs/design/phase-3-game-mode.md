# Phase 3: game mode

Status: **proposed 2026-11-07.** Scope set with the owner in a brainstorm on
2026-11-07 (decisions G1–G14 below); the approval checklist at the end is open.
Plans: [../plans/phase-3/00-overview.md](../plans/phase-3/00-overview.md).
Binding standard: [gpu-media-path.md](gpu-media-path.md). Roadmap:
[../roadmap.md](../roadmap.md#phase-3--game-mode).

## Goal

Play PC games on the Windows PC from any Oyna viewer — Windows, Mac, iPad/iPhone
and Android — so that it feels like sitting at the PC: 120 fps and above, a
controller that just works (with rumble), a mouse that aims like a local mouse,
and HDR where the screen can show it.

**User-visible outcome:** pick up an Xbox or PlayStation controller next to the
iPad, connect to the PC, start a game. The session switches into game mode by
itself, the game sees an Xbox controller, rumble arrives in the hand, the
picture runs at the iPad's 120 Hz, and HDR games look like HDR. On a phone with
no controller, an on-screen Xbox layout appears; on a Mac, the mouse locks for
aiming.

## What exists (verified in code, 2026-11-07)

| Area | State | Where |
|---|---|---|
| Gamepad wire message | OYN1 type 16, 13 bytes: `id u8, buttons u16, LT u8, RT u8, LX/LY/RX/RY i16`. TCP only. No arrival/removal, no rumble back-channel, no motion. | `crates/protocol/src/input.rs` (`GamepadEvent`) |
| Gamepad on the host | Parsed, permission-checked (`HostAction::GamepadInput`, needs control), **logged only — no injector call** | `crates/host/src/session.rs:1124`, `crates/host/src/permissions.rs:73` |
| `InputSink` trait | `pointer`, `relative_pointer`, `scroll`, `key`, `touch`, `pen`, `release_all`. **No gamepad method.** | `crates/host/src/backend.rs` |
| Controllers on viewers | **None** on Mac, iOS or WinUI (no `GameController`/`Windows.Gaming.Input`). Android maps a physical pad's left stick to **relative mouse** and buttons to clicks, not to a gamepad. | `android-client/.../MainActivity.kt:851`, `:1963` |
| Relative mouse | OYN1 mouse action 4 (signed deltas, TCP). Windows host injects it; WinUI viewer and Tauri have a "Relative mouse (games)" toggle (`oyna_presenter_set_relative`). Not on Mac, iOS or Android viewers. | `crates/viewer/src/input.rs`, `crates/oyna-win-ffi/src/presenter.rs:587` |
| UDP input (OYN2 type 12) | Kinds: pointer absolute, button, scroll, key. **No relative motion, no gamepad** — so game input still rides TCP. | `crates/protocol/src/input_udp.rs` |
| Frame rate | Windows host captures at monitor refresh, NVENC H.264/HEVC; the Tauri UI offers 30/60/90/120/144. `stream-policy` has an `Intent::Latency` ("keeps frame rate over resolution"). | `crates/windows-host`, `crates/stream-policy/src/lib.rs:97` |
| HDR | Host accepts an FP16 desktop texture but **converts it to BGRA8 SDR** before NVENC; every presenter is 8-bit (`DXGI_FORMAT_B8G8R8A8_UNORM`). No 10-bit encode, no colour metadata on the wire. | `crates/windows-host/src/capture.rs:1924`, `crates/win-presenter/native/OynaNativeVideoWindows.cpp` |
| Mac viewer renderer | `VTDecompressionSession` → `VTCreateCGImageFromCVPixelBuffer` → `CGImage` per frame (a CPU-side image, breaks R1/R2). `AVSampleBufferDisplayLayer` was dropped because it misbehaved on macOS 27. | `macos-host/App/Sources/HostApp/ViewerRenderer.swift` |
| iOS viewer renderer | `AVSampleBufferDisplayLayer` (a fallback under R3). | `ios-client/Sources/Video/VideoPresenter.swift` |
| Android viewer renderer | NDK/`MediaCodec` into a `SurfaceView`, `KEY_LOW_LATENCY`, vsync-aligned release. Closest to the target already. | `android-client/.../VideoDecoder.kt` |
| Audio | Opus 20 ms frames (`FRAME_DURATION_US = 20_000`), 96 kbps stereo. | `crates/host/src/opus.rs:28` |
| Windows virtual display | **Does not exist.** Phase 2 D10 kept IddCx off the critical path pending an EV certificate and attestation signing. | `docs/design/phase-2-effortless-connection.md` D10 |

## Scope

1. **Milestone 0 — close Phase 2's open rows** (multi-touch, QR scan-to-pair,
   video under loss, manual TCP button, warm first frame on the phone, Wi-Fi drop
   recovery) before game work starts.
2. **Game mode** as a session state: entered automatically (controller
   connected, or a full-screen game in front on the host) with a manual
   Desk/Game switch that always wins.
3. **Controllers:** up to 4 virtual Xbox 360 pads on the Windows host through
   ViGEmBus, fed from physical controllers on every viewer, with rumble back to
   the viewer, several viewers contributing pads (couch co-op), and gyro aiming
   done on the viewer.
4. **On-screen gamepad** on Android and iPad/iPhone: translucent Xbox layout
   with a simple editor (move, resize, hide; saved per host).
5. **Pointer lock / relative mouse on every viewer** (Mac, iPad, Android with a
   mouse, Windows polish), carried over UDP.
6. **High refresh:** 120 fps everywhere the screen allows, 144–240 fps on
   capable Windows/Mac viewers, variable refresh (VRR) honoured.
7. **Native renderers:** Metal on Mac and iPad/iPhone (shared Swift code),
   Android and Windows brought to the same rules, all present-on-arrival.
8. **HDR10 end to end:** HDR desktop capture → 10-bit HEVC Main10 (AV1 10-bit
   where negotiated) with PQ/BT.2020 signalling → HDR presentation on HDR
   screens; correct SDR tone-mapping everywhere else.
9. **Windows virtual display (IddCx)** that offers the viewer's size, refresh
   (up to 240 Hz) and HDR, so a headless PC games at the viewer's rate.
10. **Low-latency game audio:** 10 ms (then 5 ms) Opus frames and a smaller
    jitter target in game mode.
11. **Compatibility table** for popular games, including anti-cheat titles.
12. **Beyond the competition** (G15, plan 14): a measured bar against
    Moonlight + Sunshine, Parsec and Steam Link, and ten "magic moments" —
    pick up and play, wake and play through the lock screen and UAC, keep
    playing on another screen, friends join by scanning a QR, spectators at no
    extra encode, never-freeze grace, live latency measured without a camera,
    per-game memory, brand feel, and 4:4:4 colour.

## Non-goals

- Mac, Android or iOS **as game hosts** (G1). The Mac host keeps desk mode; its
  gamepad injection would need a DriverKit virtual-HID entitlement.
- **DualSense/DS4 features** (touchpad, light bar, adaptive triggers, motion
  passthrough to the game). Gyro is used on the viewer only (G5).
- **Working around anti-cheat** (G13): no kernel input drivers, no spoofing.
- Keyboard/mouse-mapping buttons on the touch gamepad, shareable layouts (G8
  picked the fixed layout + simple editor).
- 5.1/7.1 audio (G11), microphone passthrough (needs a signed audio driver,
  listed under "later" in the roadmap).
- Our own virtual-HID controller driver (G3: ViGEmBus now; an own driver can
  replace it later behind the same Rust trait).
- Tauri viewer features: Tauri stays on bug fixes only (proposed, see checklist).
- Internet play — Phase 4 (relay).

## Decisions

G1–G14 were made by the owner on 2026-11-07. P1–P8 are proposals from this
design that still need approval.

**G1. Host: the Windows PC only.** Game mode is offered only when the host
advertises `"game": {"version": 1}` (Windows host). Mac hosts keep desk mode.

**G2. Viewers: all four** — Windows (WinUI), Mac, iPad/iPhone, Android.

**G3. Virtual controller: ViGEmBus.** Xbox 360 emulation (rumble included) via
the ViGEmBus driver, the same driver Sunshine and Parsec users already have.
ViGEmBus is retired upstream but signed and widely installed; Oyna detects it
and offers to install it the first time a controller is used (one UAC prompt).
Behind a Rust `GamepadSink` trait so an own driver can replace it later.

**G4. Controller features:** rumble, up to 4 controllers, gyro aiming.

**G5. Gyro aiming on the viewer.** The viewer reads the controller's (or the
phone's/iPad's) gyroscope and turns it into right-stick deflection or relative
mouse motion, as the person chooses. The host sees an ordinary Xbox pad or
mouse, so no motion data crosses the wire and no DS4 emulation is needed.

**G6. HDR10 end to end** (HEVC Main10 PQ/BT.2020; AV1 Main 10-bit where already
negotiated), SDR tone-mapping on SDR viewers.

**G7. Refresh: 120 fps target plus 144–240 fps and VRR** where host and viewer
displays allow it.

**G8. On-screen gamepad:** fixed Xbox layout, translucent, with an editor to
move/resize/hide controls, saved per host.

**G9. Entering game mode:** automatic (controller connected on the viewer, or
the host reports a full-screen game in front) plus a manual Desk/Game switch
that overrides the automatic choice for the rest of the session.

**G10. Pointer lock on every viewer.**

**G11. Audio:** low-latency stereo; target ≤ 40 ms host render → viewer output.

**G12. Phase 2 gaps are Milestone 0** of this phase.

**G13. Anti-cheat:** test a short list, publish the results, never work around.

**G14. Virtual display matches the viewer** (size, refresh up to 240 Hz, HDR).
Gated on the EV certificate and attestation signing (Phase 2 D10).

**G15. Surpass every competitor** (owner, 2026-11-07). Phase 3 closes only
when "the bar" in [plan 14](../plans/phase-3/14-beyond-the-competition.md)
holds on our rig against the best of Moonlight + Sunshine, Parsec and Steam
Link — latency equal or better, no freeze over 100 ms at 3 % loss, fresh
install to playing in under 2 minutes and 10 taps, nothing behind an account or
payment — or the owner accepts a written exception for a row.

**P1. Game input goes over OYN2 UDP.** Two new `Input` event kinds (plan 03):
- `relative` carries **running totals** (`total_dx i32, total_dy i32, buttons`)
  instead of deltas. Totals are idempotent like an absolute position: the host
  applies `total − last_applied`, so a lost datagram is repaired by the next one
  and a duplicate does nothing. Only the newest relative event is kept in the
  redundancy window, like pointer positions today.
- `gamepad` carries the **full pad state** (latest wins per pad): `pad u8,
  buttons u32, LT u16, RT u16, LX/LY/RX/RY i16`. Wider than OYN1 type 16 so
  guide/share/paddles and 16-bit triggers fit; the host scales to what the
  virtual pad supports.
TCP mirroring (OYN1 type 28 `INPUT_SEQ`) keeps working as the fallback.

**P2. Controller lifecycle and rumble.** New OYN1 types (TCP, reliable):
38 `PAD_ATTACH` (viewer → host: `pad u8, kind u8, name`), 39 `PAD_DETACH`,
40 `PAD_ASSIGN` (host → viewer: `pad u8, slot u8` or "refused, all 4 slots
used"). New OYN2 type 16 `Rumble` (host → viewer, latest wins: `pad u8, low u16,
high u16, ttl_ms u16`), repeated every 100 ms while non-zero and sent once at
zero; the viewer stops rumble when `ttl_ms` runs out, so a lost "stop" never
leaves a pad buzzing. Mirrored to TCP as OYN1 type 41 `RUMBLE` when UDP is off.

**P3. Couch co-op: a "controller only" guest.** A second (third, fourth) viewer
may join a session that someone else controls, with a new permission level
**controller only**: its pads are injected, its mouse and keyboard are ignored.
Admission uses the existing approval flow (`ApprovalRequest`); the host owner
sees "Phone of Ali wants to join with a controller".

**P4. Game mode is a policy intent, not a new pipeline.** Entering game mode
sets `Intent::Latency` in `stream-policy`, raises the fps cap to the viewer's
display maximum, turns on tearing/VRR presentation on viewers that allow it,
switches audio to game frames, disables desk-only work that costs latency
(sharp-text refinement passes, local cursor while pointer-locked) and requires
UDP input when available. Leaving it restores the desk settings. One state,
carried in a new control command `SET_MODE {desk|game}` both ways, so host and
viewer always agree.

**P5. Host game detection** uses `SHQueryUserNotificationState`
(`QUNS_RUNNING_D3D_FULL_SCREEN`, `QUNS_BUSY`) plus "foreground window covers the
captured output", polled at 1 Hz, debounced 3 s. It only proposes game mode;
the viewer's manual choice wins (G9).

**P6. Colour on the wire.** The stream description (HelloAck / `StreamOpen`
JSON) gains `color: {primaries, transfer, matrix, range, bitDepth}` and an
optional `hdr: {maxCll, maxFall, masteringDisplay}`; the same values go in the
bitstream (VUI + SEI for HEVC, sequence header + metadata OBUs for AV1). A
viewer advertises `"hdr": {"version": 1, "displays": [...]}` only when its
current screen can show HDR; otherwise the host keeps encoding SDR (cheaper
than tone-mapping on the viewer). An HDR viewer moved to an SDR screen
renegotiates through the existing codec renegotiation path.

**P7. One Swift renderer for Mac and iPad/iPhone** in `apple-client-core`:
VideoToolbox → `CVMetalTextureCache` → `CAMetalLayer`, presented on decode
completion; EDR via `wantsExtendedDynamicRangeContent` and the PQ colour space;
`CAMetalDisplayLink` on ProMotion. Replaces the Mac `CGImage` path and the iOS
`AVSampleBufferDisplayLayer` path (spike G-S4 decides `CAMetalLayer` vs
`CALayer.contents = IOSurface`).

**P8. Targets** — the rows added to the roadmap table below.

## Wire changes (summary)

| Channel | Id | Name | Direction | Plan |
|---|---|---|---|---|
| OYN2 `Input` kind | 4 | `relative` (running totals) | viewer → host | 03, 07 |
| OYN2 `Input` kind | 5 | `gamepad` (full state) | viewer → host | 03 |
| OYN2 | 16 | `Rumble` | host → viewer | 03 |
| OYN1 | 38 | `PAD_ATTACH` | viewer → host | 03 |
| OYN1 | 39 | `PAD_DETACH` | viewer → host | 03 |
| OYN1 | 40 | `PAD_ASSIGN` | host → viewer | 03 |
| OYN1 | 41 | `RUMBLE` (TCP fallback) | host → viewer | 03 |
| Control command | 28 | `SET_MODE {desk, game}` | both | 02 |
| Capabilities | — | `game`, `gamepad`, `hdr`, `maxFps`, `vrr` | both | 02, 03, 08, 10 |
| Stream description | — | `color`, `hdr` metadata | host → viewer | 10 |

Every addition is capability-negotiated; an old peer never receives a type it
does not know. Ids are checked against `crates/protocol/src/header.rs` and
`crates/oyna-transport/src/packet.rs`, `crates/protocol/src/input_udp.rs` and
`crates/protocol/src/control.rs` at implementation time; free on 2026-11-07:
OYN1 26, 30, 38+; OYN2 11, 16+; UDP input kinds 4+; control commands 4–19, 28+.

## Targets (added to the roadmap's table for this phase)

Existing rows stay. Rows marked *proposed* need owner approval (P8).

| What | Target |
|---|---|
| Latency, game mode, wired or 5 GHz, 120 fps | ≤ 20 ms glass to glass (existing) |
| Latency, game mode, wired, 240 fps | ≤ 14 ms glass to glass *(proposed)* |
| Controller: button on viewer → XInput state on host, 5 GHz p95 | ≤ 8 ms *(proposed)* |
| Rumble: XInput set on host → motor on viewer, p95 | ≤ 30 ms *(proposed)* |
| Frame pacing at 120 fps, wired, 10 min | present-gap p99 ≤ 12.5 ms, no gap > 50 ms *(proposed)* |
| Game fps cost of streaming (host, 1440p120, RTX 5070) | ≤ 3 % fewer game fps than without Oyna *(proposed)* |
| Entering game mode (auto or manual) | ≤ 1 s, no reconnect, no keyframe storm *(proposed)* |
| HDR round trip (10-bit PQ test pattern) | PSNR ≥ 45 dB on the decoded 10-bit frame; metadata matches; no visible banding on the ramp *(proposed)* |
| SDR viewer of an HDR host | no washed-out or clipped picture on the reference set *(proposed)* |
| Game audio | ≤ 40 ms host render → viewer output (G11) |
| Phone battery, 1 h game streaming at 120 fps | ≤ 20 % *(proposed)* |
| Freezes at 3 % random loss, game mode | none longer than 100 ms (G15) |
| Fresh install → playing with a controller | < 2 min, < 10 taps, no account/PIN/ports (G15) |
| Controller on → playing (PC awake / asleep) | ≤ 5 s / ≤ 20 s (G15) |
| Latency vs competitors on the same rig | equal or better p50 and p95 (G15) |

## Milestones (proposed order)

0. **Phase 2 close-out** (plan 01).
1. **Spikes** G-S1..G-S8 (overview), records in `docs/verification/phase-3-spike-*.md`.
2. **Foundations:** wire + capabilities (03-M1), game mode state (02-M1..M3),
   `GamepadSink` + ViGEm on the host (04).
3. **Controllers on viewers** (05) and **pointer lock** (07): the first
   playable build — physical controller from every viewer at 60 fps SDR.
4. **Native renderers** (09) and **high refresh** (08): 120 fps everywhere,
   240 fps/VRR on capable screens.
5. **On-screen gamepad** (06) and **game audio** (12).
6. **HDR** (10), then the **virtual display** (11) when signing is ready.
7. **Close** (13): rig matrix, compatibility table, a week of evening play,
   phase report.

Plan 14 runs across the stages: the head-to-head baseline (14-M1) with the
spikes, magic moments as their foundations land, the final head-to-head
(14-M9) as the last gate before close.

## Risks

| Risk | Effect | Mitigation |
|---|---|---|
| ViGEmBus is retired upstream; a future Windows update could break or block it | No controllers on the host | `GamepadSink` trait; detect failures and say so; own-driver option stays open (needs the same signing as IddCx) |
| Installing ViGEmBus needs admin and a reboot on some systems | Friction on first use | Ask only on first controller use; explain; never silent |
| EV certificate / attestation not in hand | No virtual display → no 240 Hz/HDR on a headless PC | Plan 11 is last and off the critical path; physical monitor (or an HDMI dummy plug) is the documented fallback |
| NVENC 10-bit + 240 fps throughput on the RTX 5070 at 1440p | Frame drops | Spike G-S2 measures encode time per frame; policy picks 1080p240 or 1440p144 when needed |
| HDR capture via Desktop Duplication delivers FP16 scRGB; conversion to P010/PQ needs a shader pass | Breaks R2 "zero copies" | Registered exception (one shader pass is unavoidable: colour conversion); measured |
| `AVSampleBufferDisplayLayer` problems on macOS 27 may also hit EDR paths | Mac HDR delayed | Spike G-S4 before plan 09 hardens |
| iPadOS pointer lock only works full screen, not in Stage Manager windows | Mouse aiming unavailable in windows | Show why; offer full screen |
| Android OEMs differ on HDR and 120 Hz (`Surface.setFrameRate`) | Uneven experience | Capability-driven policy (never by model), measured on the Honor phone and the panel |
| Anti-cheat titles reject injected input | Some games unplayable | Documented in the compatibility table (G13) |
| Scope is large (14 plans) | Phase drags | Playable build after stage 3; HDR and IddCx can ship as 3.1 if they slip (checklist) |

## Approval checklist (open)

- [ ] G1–G14 recorded as above (owner, 2026-11-07).
- [ ] P1 game input over UDP with running-total relative motion.
- [ ] P2 pad lifecycle and rumble messages and ids.
- [ ] P3 "controller only" guests for couch co-op.
- [ ] P4 game mode as a policy intent; P5 host detection.
- [ ] P6 colour signalling; HDR only to viewers whose screen is HDR.
- [ ] P7 one Swift Metal renderer for Mac and iPad/iPhone.
- [ ] P8 the proposed target rows.
- [ ] Tauri viewer gets no Phase 3 features (bug fixes only, as in Phase 1).
- [ ] HDR (plan 10) and virtual display (plan 11) may ship as Phase 3.1 if they
      would hold up the rest.
- [ ] Status of the EV certificate and attestation signing (Phase 2 D10).
- [ ] The game list for the compatibility table (plan 13).
- [x] G15 surpass every competitor; "the bar" gates the close (owner, 2026-11-07).
- [ ] Plan 14 moments: secure-desktop Windows service (2), web controller for
      guests without the app (4b), gap-aware pacing (6), 4:4:4 (10).
