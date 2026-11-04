# Phase 2: effortless connection and classroom casting

Status: **draft for the owner, 2026-11-04. Nothing here is approved yet.** The
questions at the end need answers before any plan is written or code starts.
Context: [../vision.md](../vision.md), [../architecture.md](../architecture.md),
[../roadmap.md](../roadmap.md),
[phase-1-mac-mini-from-windows.md](phase-1-mac-mini-from-windows.md),
[../plans/phase-1.5-one-app.md](../plans/phase-1.5-one-app.md). Flows,
components and the per-platform feature table:
[native-experience.md](native-experience.md).

## Goal

Devices that belong together find each other and connect the way Apple devices
do: no addresses, no menus, no waiting. Two concrete outcomes prove it:

1. **A teacher casts a Windows laptop to a classroom panel in one click** after
   the first time, over 2.4 GHz Wi-Fi, touches the panel to control the laptop,
   hears the laptop's sound on the panel, and can Pause.
2. **Your own devices feel like one system.** A trusted device is one tap away,
   the picture is up within a second, a Wi-Fi drop heals by itself, and a session
   can move to another of your devices.

The roadmap called Phase 2 "classroom casting". This draft keeps that as the
core and adds the "effortless" layer from the vision, because casting is the
first place a stranger to the product meets it, and it has to feel magic there.

## What exists (verified in code, 2026-11-04)

- **Room trust is done in the core.** `crates/core/src/trust` has
  `DeviceKind::Room`, `StoreMode::Room` and the fixed `Permissions::ROOM`
  (`CAST | TOUCH_BACK`). Room devices never send or accept introductions. Tests
  cover it (Phase 0 M9/M10).
- **Android Room mode exists, but in the wrong direction for casting.**
  `ScreenHostService.kt:198` uses the room identity and opens a room pairing
  offer when the *Android device shares its own screen*. A classroom panel must
  *show the laptop's screen*. The room store, admin PIN (salted, `HostActivity`)
  and "Clear room pairings" are reusable; the session direction is not.
- **Android viewer is half Kotlin, half Rust.** The OYN2 FEC and reordering
  receiver is already Rust through JNI (`oyna-transport/src/android_jni.rs`,
  used by `Oyn2Receiver.kt`), but OYN1 control, decode and audio are Kotlin
  (`StreamClient.kt`, `VideoDecoder.kt`, `AudioPlayer.kt`). The architecture
  rule says only Rust speaks the protocol, and the 2026-10-31 decision moves
  Android decode, audio and protocol to Rust through the NDK. Not started
  beyond the receiver.
- **The Rust viewer already has a UniFFI surface.** `crates/host-ffi` wraps
  `oyna-viewer` (`RemoteSession`, `ViewerEvents`, `ViewerPairing`,
  `discover_hosts`) for the Mac app. UniFFI can generate Kotlin from the same
  crate.
- **iOS viewer works but is its own stack** (`ios-client/`, Swift OYN1 parser,
  pinned-certificate pairing, not the Phase 0 device identity). Phase 1.5 moved
  it to Phase 2.
- **Windows host:** WGC capture, WASAPI loopback audio (`windows-host/src/audio.rs`),
  pointer and keyboard through `SendInput` (`backend.rs:155`). **No touch or pen
  injection**, and **no touch or pen messages on the wire** (`crates/protocol`).
  No "Cast to" UI in `windows-app/`.
- **Pause:** `HostStatus.paused` exists in `crates/host-ffi/src/lib.rs:183`;
  there is no Pause control on Windows and no "paused" state on the viewer.
- **Discovery:** mDNS plus a /24 port probe (`crates/bonjour-discovery`), with
  anonymous rotating `rid` resolved only by trusted devices. **No UDP broadcast
  discovery** (broadcast is used only by Wake-on-LAN, `viewer/src/wake.rs`).
- **Network:** OYN2 has Reed-Solomon FEC and an ABR controller
  (`oyna-transport/src/abr.rs`) driven by loss, NACKs, RTT and arrival gaps. It
  is **not delay-gradient based** and FEC is not tuned for 2.4 GHz. The host
  falls back to TCP video when the OYN2 sender *fails* (`host/src/session.rs:431`),
  but nothing detects a network that silently drops UDP.
- **Speed today:** resume after a host restart took 4.7 s; a cold first frame
  was not re-timed in Phase 1 (target ≤ 1 s).
- **Carried over from Phase 1** by the 2026-11-02 Core + Quality ruling: plan 05
  (Mac virtual display), plan 20 (shared Mac use, privacy curtain), plan 11
  (encoder hints, slices, 4:4:4, VRR), 04-M5..M7 (direct D3D11VA decode and
  media-path counters), SC2–SC4 (resume token, take over, Mac mute), MD3
  (one WinUI window per display), N1/N2 (Wi-Fi DSCP, ECN/L4S), R2–R4 (frontier
  research), WS-03b (pairing v2 in Swift and Kotlin), the Tauri retirement, and
  the mobile clients.

## Scope (proposed)

Four tracks, in this order of importance:

**A. Classroom casting.** Android Room panel as a viewer · "Cast to" on Windows
with one-click recast · multi-touch and pen from the panel · laptop audio on the
panel · Pause · admin lock.

**B. Effortless connection.** Sub-second connect to trusted devices · automatic
resume with a token (SC2) · take over a session from another of your devices
(SC3) · device cards with a live picture · QR first-device onboarding with
scan to pair ([scan-to-pair.md](scan-to-pair.md), approved as N8) · Windows
Wake-on-LAN.

**C. Bad Wi-Fi.** Delay-based congestion control · FEC tuned on the 2.4 GHz
profile · UDP broadcast discovery · automatic TCP fallback when UDP is blocked ·
Wi-Fi priority marking (N1).

**D. One core everywhere.** Android viewer on `crates/viewer` through the NDK ·
iOS viewer on the shared core and Phase 0 identity · pairing v2 in Swift and
Kotlin (WS-03b), then legacy pairing off.

## Non-goals (proposed)

Game mode, 120 fps, controllers (Phase 3) · relay and Linux (Phase 4) · shared
mouse and keyboard across devices · second monitor (Sidecar for everyone) ·
universal clipboard beyond today's on-request text · drawing on the panel ·
phone as slide clicker · QUIC (measured only, see D7) · frontier research R2–R4 ·
HDR.

## Decisions (proposed, need owner approval)

**D1. Casting direction: the laptop dials, then serves.** The panel is the
viewer; the laptop is the host. To cast, the laptop opens the TLS connection *to
the panel* and, after mutual authentication, the roles flip: the laptop serves
the stream on that same connection. Why: school laptops are often managed, with
inbound connections blocked; the panel is a device we set up, so it can always
listen. It also means "Cast to" works with no host-side listening at all. Cost:
a capability-gated role flag in the OYN1 hello and a dial-out path in
`crates/host`. The alternative (panel dials the laptop) needs no protocol change
but fails on locked-down laptops.

**D2. The panel runs the Rust viewer.** The Android Room panel is a viewer built
on `crates/viewer` through UniFFI Kotlin bindings for control and the NDK
(`AMediaCodec` on a `SurfaceView`, AAudio) for media, per the architecture
decision. Kotlin keeps only the Room UI, admin lock and the platform shell. The
existing Kotlin protocol code is retired once the Rust viewer matches it. This is
also the start of track D, so the panel and the phone viewer share one path.

**D3. First cast and recast.**
- The panel shows a full-screen idle card: room name ("Room 204"), "Cast from
  Oyna on your laptop", and nothing else. No settings visible without the admin
  PIN.
- The laptop's tray lists nearby rooms (mDNS service type for rooms plus UDP
  broadcast, D6). First cast: pick the room; both screens show the six digits
  and four emblems; the teacher taps Yes **on the laptop** and confirms on the
  panel. That makes a room pairing (existing core code).
- After that, the tray's first item is **Cast to Room 204** and a keyboard
  shortcut recasts. If the laptop is already in the room, it just starts.
- Proposed: room pairing on the panel can require the admin PIN (owner choice,
  see the checklist), so a student cannot pair a laptop on their own.

**D4. Who is casting, and switching.** Only one cast is shown at a time. A
second paired laptop that casts shows "Aziza wants to cast" on the panel and on
the current caster; the panel accepts with one tap and the old cast ends. Nobody
is replaced silently. The panel always shows the caster's name in a small
corner label (honest state).

**D5. Touch, pen, audio and Pause.**
- New capability-gated OYN1 input messages for multi-touch contacts and pen
  (pressure, tilt, eraser, barrel). Sent only with `TOUCH_BACK` in a room
  session or `CONTROL` in a personal one.
- The Windows host injects them with `InjectSyntheticPointerInput` (real touch
  and pen, not mouse emulation). The Mac host maps touch to pointer and
  gestures, since macOS has no touch injection.
- Audio: the existing WASAPI loopback and Opus path; the panel plays it with
  AAudio. Proposed default: the laptop's own speakers mute while casting
  (like SC4 on the Mac), restored when the cast ends.
- Pause: a button on the laptop's cast banner and a shortcut. The host stops
  sending video (audio too), the panel keeps the last frame with a calm
  "Paused" label, and Resume sends one fresh frame. This reuses
  `HostStatus.paused` and the still-screen path, so a pause costs no bandwidth.

**D6. Finding devices when mDNS is blocked.** Many school and office networks
drop multicast. Add a UDP broadcast probe on one fixed port: the viewer (or
caster) sends a small query; trusted devices and room panels answer with the
same anonymous rotating `rid` they put in mDNS, so a stranger on the network
learns nothing new. Results merge with mDNS and the /24 probe, deduplicated by
device id.

**D7. Bad Wi-Fi.**
- Replace the loss-driven ABR decrease with a delay-gradient controller: the
  sender stamps each OYN2 packet with its send time (today only the frame
  carries a `timestamp_us`), the receiver reports the one-way delay trend in
  each report, and the sender backs off *before* queues overflow. Loss stays a
  second signal. Both additions are capability-gated.
- Tune FEC parity against the throttled 2.4 GHz profile on the rig, with
  measured numbers in the phase report.
- TCP fallback: if no OYN2 packet arrives within 1 s of the session start, or
  the path loses UDP for 3 s mid-session, the session moves video to the TLS
  connection and says so once, quietly ("Using a slower connection").
- Wi-Fi priority marking (N1, DSCP/WMM) on Windows, where Phase 1 found our
  marking dropped. ECN/L4S (N2) stays later.
- QUIC is **measured, not adopted**: one rig run comparing a `quinn` datagram
  prototype with OYN2 on the 2.4 GHz profile. The switch would be its own
  decision.

**D8. Connect in under a second.**
- Trusted desktops on mains power keep TLS session tickets for each other, so a
  connect is one round trip plus the first key frame.
- The device list starts the connection when the pointer rests on a card or
  the card gets focus (pre-connect), and cancels it if nothing is clicked within
  3 s. Phones never pre-connect (battery).
- The host keeps the encoder warm only while a trusted viewer is pre-connected.
- Resume token (SC2): a short-lived token from the last session lets a viewer
  come back after a drop without a full handshake. Target from the roadmap:
  picture back ≤ 300 ms after the network returns.

**D9. Take over (SC3).** If you are viewing your Mac from the PC and open the
same Mac on your iPad, the iPad asks "Move here?" and the PC session ends with a
note. Only between your own devices; never in Room mode.

**D10. Windows virtual display (IddCx).** Keep it in Phase 2, but **not on the
critical path**: casting ships first with the laptop's real resolution scaled to
the panel. The driver lands when the EV certificate and Microsoft attestation
signing are in hand. Procurement starts at approval because it takes weeks.
The Mac virtual display (plan 05) is decided alongside it.

**D11. What happens to the rest of the Phase 1 carry-over.** Proposed:
- **In Phase 2:** SC2, SC3, SC4 (B/D5), N1 (D7), WS-03b (D), 04-M7 media-path
  counters (needed to prove efficiency), MD3 if time allows.
- **Phase 3 (game mode needs them):** plan 11 encoder hints, slices, 4:4:4, VRR;
  04-M5/M6 direct D3D11VA; R2 beam racing.
- **Later, no phase:** plan 20 privacy curtain, R3, R4, N2.
- **Tauri retirement:** when the Android and iOS viewers reach parity in track D.

## Targets (added to the roadmap's table for this phase)

| What | Target |
|---|---|
| Recast to a remembered room | ≤ 1 click, picture on the panel ≤ 1.5 s |
| First cast to a new room, from opening the tray | ≤ 20 s including the code check |
| Trusted device to first frame on LAN (cold, with ticket) | ≤ 1 s |
| Touch on the panel to change on the panel | ≤ 60 ms p95 on 2.4 GHz |
| Discovery on a network that blocks multicast | rooms and trusted devices found ≤ 2 s |
| UDP blocked | session still works over TCP, switch ≤ 1 s |
| Paused panel | < 20 kbps |

The existing targets (35 ms desk latency, 60 ms p95 on bad 2.4 GHz, no freezes
over 200 ms at 3% loss, 300 ms recovery, host CPU < 5%) still gate the phase.

## Milestones (proposed order)

1. **Rig and baseline:** 2.4 GHz throttle profile, a multicast-blocking access
   point, and a cold first-frame measurement.
2. **Android viewer on `crates/viewer`** (Kotlin bindings, NDK decode and
   AAudio), behind a flag next to the Kotlin path.
3. **Room panel on that viewer:** idle card, admin lock, room pairing as viewer.
4. **Dial-and-serve (D1)** in `crates/host` and **Cast to** in the WinUI tray.
5. **Touch and pen (D5)** wire messages and Windows pointer injection; audio;
   Pause.
6. **Discovery broadcast (D6)** and **TCP fallback (D7)**.
7. **Delay-based controller and FEC tuning (D7)**, measured on the rig.
8. **Fast connect, resume token, take over (D8, D9).**
9. **iOS viewer on the shared core; pairing v2 everywhere; legacy pairing off.**
10. **IddCx** when signing is ready (D10).
11. **Close:** a week of daily use in a real classroom, numbers in the phase
    report.

## Risks

- `InjectSyntheticPointerInput` needs a pointer device per host session and
  behaves differently on secure desktops (UAC, lock screen) → test on both;
  fall back to mouse emulation there.
- Classroom panels are often old Android versions with weak decoders → measure
  the target panel early in milestone 2; H.264 as the floor.
- School networks with client isolation block device-to-device traffic
  entirely → no LAN fix exists; the panel says so plainly, and the relay
  (Phase 4) is the answer.
- The role flip (D1) touches the session state machine → behind a capability,
  with the Phase 1 verification flows as the regression list.
- Moving Android to the Rust viewer regresses today's Kotlin client → both paths
  ship behind a flag until parity on the rig.
- EV certificate and attestation signing are slow and external → D10 keeps
  them off the critical path.
- Pre-connect wastes power or reveals presence → mains power only, trusted
  devices only, and it is cancelled after 3 s.

## Approval checklist (open)

- [ ] Phase 2 scope: tracks A–D as above, classroom casting first.
- [ ] D1 the laptop dials the panel and serves on that connection.
- [ ] D2 the panel runs the Rust viewer through the NDK (Kotlin protocol retired).
- [ ] D3 room pairing on the panel needs the admin PIN: always / optional / never.
- [ ] D4 a second caster asks; the panel accepts with one tap.
- [ ] D5 the laptop's speakers mute while casting.
- [ ] D6 UDP broadcast discovery with the anonymous `rid`.
- [ ] D7 delay-based controller; TCP fallback rules; QUIC measured only.
- [ ] D8 pre-connect on hover for desktops on mains power.
- [ ] D9 take over between your own devices.
- [ ] D10 IddCx off the critical path; start EV certificate procurement now.
- [ ] D11 carry-over split between Phase 2, Phase 3 and later.
- [ ] The targets table above.
- [ ] Which classroom panel model is the reference device on the rig.
