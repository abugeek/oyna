# Roadmap

Status: agreed 2026-10-31, re-planned 2026-11-16 around continuity between your
own devices (see [vision.md](vision.md)); classroom casting retired. There is no
fixed release date: each phase ships when it meets its targets, not before.

## How every phase runs

1. A short design doc in `docs/design/` or a task plan in `docs/tasks/`,
   approved before any code. Media work follows
   [design/gpu-media-path.md](design/gpu-media-path.md).
2. Small, reviewed commits; formatting, lints and tests pass.
3. Measured on the real-device rig; the numbers go into the phase report.
4. A week of daily use on the developer's own devices.
5. Ship, then the next phase.

## Order at a glance

| Phase | What | Status |
|---|---|---|
| 0 | Shared core and trust | done |
| 1 | The Mac mini from Windows | done |
| 2 | Effortless connection | done, real-device gaps |
| 3 | Game mode | in progress — its own track, runs alongside |
| — | Task 26: quality overhaul | in progress — finishes before Phase 4 |
| 4 | Your devices: tiers and onboarding | next |
| 5 | Drop, universal clipboard, beyond the LAN | |
| 6 | Shared mouse and keyboard | |
| 7 | Second display, handoff and the rest of continuity | |
| 8 | Linux | after the four core platforms |

Platform order inside every phase: Windows, macOS, Android, iPhone/iPad.

## Phase 0 — shared core and trust

Status: **closed 2026-10-31 for the available hardware.** The two-Mac
host/viewer pass is deferred to a later stabilization phase.

- A shared Rust core crate with a UniFFI API for the native apps.
- Device identity keys in hardware-backed storage.
- Pairing by comparing a code and emblem (typing as fallback); attempt limits;
  expiry.
- Device group: introductions, per-device permissions, revocation from any device.
- Mutually authenticated sessions with per-session keys.

Design: [design/phase-0-core-and-trust.md](design/phase-0-core-and-trust.md).

## Phase 1 — the Mac mini from Windows

- Mac host as a menu-bar app plus a login-window helper; starts with the Mac.
- Headless first setup through macOS Screen Sharing.
- WinUI 3 Windows app: tray, native session windows, D3D11 renderer.
- Ctrl/Cmd mapping; in-session clipboard and file transfer; sharp text when
  the screen is still; intra-refresh.

## Phase 2 — effortless connection

Status: **implemented on all platforms; real-device pass done 2026-11-07 with
gaps** (Wi-Fi drop recovery is OS-bound; multi-touch, video under loss and the
manual TCP button are still unmeasured; no phone has scanned the pairing QR
yet). See `docs/verification/phase-2-*.md` and
[design/phase-2-effortless-connection.md](design/phase-2-effortless-connection.md).

Started as classroom casting; the classroom parts (Android Room mode, admin
PIN, "Cast to" a room) were retired on 2026-11-16 and are removed in Phase 4.
What stays:

- Windows virtual display through an IddCx user-mode display driver (size and
  refresh follow the viewer window); needs Microsoft attestation signing and an
  EV code-signing certificate.
- Touch from a tablet controls the computer; computer audio on the viewer; Pause.
- 2.4 GHz hardening: delay-based congestion control, tuned FEC, UDP broadcast
  discovery, TCP fallback for networks that block UDP.

## Phase 3 — game mode (own track)

Status: **in progress since 2026-11-07**, continues alongside the phases below.
Design: [design/phase-3-game-mode.md](design/phase-3-game-mode.md); plans and
per-milestone state: [plans/phase-3/00-overview.md](plans/phase-3/00-overview.md),
[plans/phase-3/PROGRESS.md](plans/phase-3/PROGRESS.md).

Landed: the Desk/Game mode state machine and policy, the game input wire
(relative motion, pads, rumble), controller-only guests, shared controller
mapping, Windows game-input FFI, WinUI controller input, the Desk/Game/Auto
switch, raw-mouse pointer lock, full-screen detection, the display capability
and `maxFps`, the pad latency probe, ViGEmBus virtual pads with rumble, the
viewer FFI for Swift, physical controllers on Mac/iPad/iPhone, the controller
driver install offer, keyframe-free mode switches, the display selector,
viewer-capped frame rate, game-took-the-mouse reporting, and the Mac pairing QR.

Owed before it closes: the hardware passes the plans name, the Android half of
the viewer FFI, on-screen gamepad overlays, pointer lock on Mac and iPad,
120–240 fps and VRR, HDR, game audio, up to 4 controllers, gyro aiming, a game
compatibility table, and the measured bar against Moonlight + Sunshine, Parsec
and Steam Link. Blocked on hardware: the virtual display (attestation signing).

## Before Phase 4 — task 26, quality overhaul

Finish [tasks/26-quality-overhaul](tasks/26-quality-overhaul/README.md), which
is in progress, before starting Phase 4.

## Phase 4 — your devices: tiers and onboarding

- **Three ways to connect**: Just This Once, Saved, My Devices; Saved devices
  ask before connecting by default; personal features gated on My Devices; a
  remembered visitor becomes Saved; only My Devices sign approvals; trust store
  format bump (people re-pair). Removes Room mode and the admin PIN.
  Plan: [tasks/27-device-tiers-once-saved-my-devices](tasks/27-device-tiers-once-saved-my-devices/IMPLEMENTATION_PLAN.md).
- **Onboarding and device names**: a friendly, editable name that reaches your
  other devices; a short shared onboarding on every app; English, Uzbek and
  Russian; opt-in crash reports through a prefilled GitHub issue.
  Plan: [tasks/28-onboarding-and-device-names](tasks/28-onboarding-and-device-names/IMPLEMENTATION_PLAN.md).
- The core feature-policy table (who may use which feature, when) that every
  later phase calls.

## Phase 5 — Drop, universal clipboard, beyond the LAN

- **Drop**: AirDrop-style sending between all platforms; direct to My Devices,
  ask on Saved, opt-in "Everyone nearby" for 10 minutes.
- **Universal clipboard** with shared history; lazy pull on paste; passwords
  skipped; asks before pulling more than 25 MB over the internet.
- **Beyond the LAN, no traffic through Oyna**: tiny self-hostable rendezvous
  (addresses only, rotating keys), IPv6 / port mapping / hole punching, the
  person's own VPN (Tailscale, ZeroTier, WireGuard), one of their own devices
  as relay, self-hosted relay. Spike `iroh` first. Updates
  [design/relay-and-linux.md](design/relay-and-linux.md), which still assumes a
  public relay.
- Wake-on-LAN and find/ring.

## Phase 6 — shared mouse and keyboard

- Phone as trackpad and keyboard (any tier allowed by the policy table).
- Windows ↔ macOS pointer and keyboard across screen edges, drag-to-arrange
  layout, lock-screen reach, dragging files across the edge.
- Android as a target through its accessibility service.

## Phase 7 — the rest of continuity

Second display (started from the display side; Windows IddCx first), handoff
(links, documents, then live sessions), phone as webcam, notification
mirroring (Android first), and the "Get to know Oyna" page growing with each.
Later ideas, in no fixed order: phone as slide clicker, command palette,
microphone passthrough (needs a signed audio driver).

## Phase 8 — Linux

Linux host and viewer (GTK4 on the shared core), catching up on the features
above. Wayland input and capture go through the desktop portals.

## Quality targets

A phase passes only when it meets these on the rig.

| What | Target |
|---|---|
| My Device to first frame | ≤ 1 s on LAN |
| Latency, desk mode, good Wi-Fi | ≤ 35 ms glass to glass |
| Latency, game mode, wired or 5 GHz, 120 fps | ≤ 20 ms |
| Latency, game mode, wired, 240 fps *(proposed, Phase 3)* | ≤ 14 ms |
| Controller press → game sees it, 5 GHz p95 *(proposed, Phase 3)* | ≤ 8 ms |
| Game audio, host → viewer output *(Phase 3)* | ≤ 40 ms |
| Latency on bad 2.4 GHz (p95) | ≤ 60 ms |
| Freezes at 3% random loss | none longer than 200 ms |
| Recovery after a 1 s Wi-Fi drop | picture back ≤ 300 ms after the network returns |
| Text after the screen goes still | sharp within 0.5 s |
| Traffic with no change on screen | < 100 kbps |
| Host CPU (Mac mini, 1440p60) | < 5% |
| Phone battery, 1 h viewing | ≤ 15% |
| App launch / tray open / idle memory | < 300 ms / < 50 ms / < 100 MB |
| Paste of copied text on another My Device, LAN *(proposed, Phase 5)* | ≤ 300 ms |
| Drop: nearby device appears *(proposed, Phase 5)* | ≤ 2 s |
| Pointer crossing to the next screen, LAN *(proposed, Phase 6)* | ≤ 30 ms, no visible jump |
| Idle cost of continuity, phone *(proposed, Phase 5)* | ≤ 1% battery per hour |

Bluetooth coexistence on the Honor phone (about 200 ms Wi-Fi gaps every 0.6 s)
cannot be hidden by FEC; its target is no visible freeze, a gentle quality drop,
and a one-time hint to use 5 GHz.

## Phase 0 close-out

The issues carried into the phase were fixed before closing it:

- PIN pairing is gone; `pairingRequiresFullEntropyKey` passes against 64-byte
  long codes.
- `testNearbyHostDiscovery` matches the "name, Found nearby" row.
- The six iOS video tests pass `--diagnostics`; the paired UI test uses the
  shipping device-pairing path and the full suite passes 9/9.
- The Simulator no longer blocks pairing on an unanswerable LocalAuthentication
  prompt.
- The desktop revoke no longer freezes on the Windows Hello prompt.
- One-off control, Remember, trust listing/revocation and connection-error
  states were exercised; see the verification record.

Deferred: a two-Mac host/viewer pass. Xcode on the Mac mini needed a component
update before simulators would run; that is a rig setup fact, not a product
issue.
