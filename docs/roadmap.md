# Roadmap

Status: agreed 2026-10-31. There is no fixed release date: each phase ships when
it meets its targets, not before.

## How every phase runs

1. A short design doc in `docs/design/`, approved before any code. Media work
   follows [design/gpu-media-path.md](design/gpu-media-path.md).
2. Small, reviewed commits; formatting, lints, tests and `npm run check:ipc` pass.
3. Measured on the real-device rig; the numbers go into the phase report.
4. A week of daily use. Classroom builds go to the teacher only once polished.
5. Ship, then the next phase.

## Phase 0 — shared core and trust

Status: **closed 2026-10-31 for the available hardware.** The two-Mac
host/viewer pass is deferred to a later stabilization phase; none of the
remaining Phase 1 work depends on it.

The foundation every app builds on.

- A shared Rust core crate with a UniFFI API for the native apps.
- Device identity keys in hardware-backed storage.
- Pairing by comparing a code and emblem (typing as fallback); attempt limits;
  expiry.
- Device group: introductions, per-device permissions, revocation from any device.
- Mutually authenticated sessions with per-session keys.
- Removes the unsafe PIN mode (see the design doc).

Design: [design/phase-0-core-and-trust.md](design/phase-0-core-and-trust.md).

## Phase 1 — the Mac mini from Windows

- Mac host as a menu-bar app plus a login-window helper; starts with the Mac.
- Headless first setup through macOS Screen Sharing.
- WinUI 3 Windows app: tray, native session windows, D3D11 renderer.
- Virtual display that follows the window; Ctrl/Cmd mapping; clipboard and file
  drop; sharp text when the screen is still; intra-refresh.

## Phase 2 — classroom casting

Status: **implemented on all platforms; real-device pass done 2026-11-07 with gaps** (Wi-Fi drop recovery is OS-bound, multi-touch, video under loss and the manual TCP button are still unmeasured; QR pairing now has a code to scan but no phone has scanned it). See `docs/verification/phase-2-windows-android-hardware.md`.
Code, wire messages and per-platform UI have landed; verification records are in
`docs/verification/phase-2-*.md`. Windows, Android and iOS builds, and the
classroom quality targets, still need a run on real devices. Design:
[design/phase-2-effortless-connection.md](design/phase-2-effortless-connection.md)
(adds an "effortless connection" track and sorts the Phase 1 carry-over).

- Android Room mode on the panel; Windows "Cast to" with one-click recast.
- Windows virtual display through an IddCx user-mode display driver (size and
  refresh follow the viewer window); needs Microsoft attestation signing and an
  EV code-signing certificate (decided 2026-10-31).
- Touch from the panel controls the laptop; laptop audio on the panel; Pause.
- 2.4 GHz hardening: delay-based congestion control, tuned FEC, UDP broadcast
  discovery, TCP fallback for networks that block UDP.

## Phase 3 — game mode

Status: **in progress since 2026-11-07.** Design:
[design/phase-3-game-mode.md](design/phase-3-game-mode.md); plans:
[plans/phase-3/00-overview.md](plans/phase-3/00-overview.md); per-milestone
state and the verification record that proves each one:
[plans/phase-3/PROGRESS.md](plans/phase-3/PROGRESS.md). Host is the Windows PC;
viewers are Windows, Mac, iPad/iPhone and Android. Starts by closing the Phase 2
gaps (Milestone 0).

Landed so far: the Desk/Game mode state machine and its policy, the game input
wire (relative motion, pads, rumble), controller-only guests, the shared
controller mapping, the Windows game-input FFI, WinUI controller input, the
WinUI Desk/Game/Auto switch, WinUI raw-mouse pointer lock, host full-screen
detection, the display capability and the host's `maxFps`, the pad latency
probe hook, the ViGEmBus virtual pads with rumble back to the viewer, the viewer
FFI that carries the shared rules into Swift, physical controllers on the Mac,
iPad and iPhone, the controller driver's status and its one install offer, an
encoder reconfigure that makes a mode switch cost no keyframe, the engine's
display selector so "match this screen" actually matches, the viewer's screen
capping the frame rate, the host reporting when a game takes the mouse, and a
pairing QR code the Mac sheet draws.

Owed before the phase closes: the hardware passes the plans name (a controller
on each viewer, a 20× mode switch in a live session, a fresh Windows user for
the driver install), the Android half of the viewer FFI, the on-screen gamepad
overlays, pointer lock on Mac and iPad, 120–240 fps and VRR, HDR, game audio,
and the measured bar against Moonlight + Sunshine, Parsec and Steam Link.
Blocked on hardware: the virtual display (attestation signing).

- 120 fps, controllers with rumble, relative mouse, on-screen gamepad.
- Native renderers on Mac, iPad and Android; HDR.
- Added 2026-11-07: up to 4 controllers (couch co-op from several devices),
  gyro aiming, 144–240 fps and VRR, game audio, a Windows virtual display that
  matches the viewer, a game compatibility table, and a measured bar against
  Moonlight + Sunshine, Parsec and Steam Link that gates the close (plan 14).

## Phase 4 — beyond the local network

- Rendezvous and relay server, self-hostable plus a public one.
- Linux host and viewer (GTK4 on the shared core).

Later features, in no fixed order: second monitor, shared mouse and keyboard,
universal clipboard and file drop, handoff, Wake-on-LAN, drawing on the panel,
phone as slide clicker, command palette, microphone passthrough (needs a signed
audio driver).

## Quality targets

A phase passes only when it meets these on the rig.

| What | Target |
|---|---|
| Trusted device to first frame | ≤ 1 s on LAN |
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

Bluetooth coexistence on the Honor phone (about 200 ms Wi-Fi gaps every 0.6 s)
cannot be hidden by FEC; its target is no visible freeze, a gentle quality drop,
and a one-time hint to use 5 GHz.

## Phase 0 close-out

The issues carried into the phase were fixed before closing it:

- PIN pairing is gone; `pairingRequiresFullEntropyKey` passes against 64-byte
  long codes.
- `testNearbyHostDiscovery` matches the “name, Found nearby” row.
- The six iOS video tests pass `--diagnostics`; the paired UI test now uses the
  shipping device-pairing path and the full suite passes 9/9.
- The Simulator no longer blocks pairing on an unanswerable LocalAuthentication
  prompt.
- The desktop revoke no longer freezes on the Windows Hello prompt.
- One-off control, Remember, room-PIN clear, trust listing/revocation and
  connection-error states were exercised; see the verification record.

Deferred, with no Phase 1 dependency: a two-Mac host/viewer pass. Xcode on the
Mac mini needed a component update before simulators would run; that is a rig
setup fact, not a product issue.
