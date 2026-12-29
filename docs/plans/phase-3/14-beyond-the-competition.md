# 14 — Beyond the competition: the bar and the magic moments

Owner direction (2026-11-07): Phase 3 must surpass every competitor, not match
them, and carry Oyna's magic ([../../vision.md](../../vision.md#the-magic)) into
games. This plan turns that into a measurable bar and ten moments that no other
product offers together. Every claim here is proven by the head-to-head in M1/M9
on our own rig, with measured numbers only (owner decision N7 applies:
comparisons use only what we measured).

## The bar (Phase 3 does not close without it)

On the same rig, network, game and settings, against the best of Moonlight +
Sunshine (and the Apollo fork), Parsec and Steam Link:

| Dimension | Oyna must be |
|---|---|
| Glass-to-glass latency, 120 fps, wired and 5 GHz | **equal or better** than the best competitor (p50 and p95) |
| Freezes at 3 % random loss, game mode | **none longer than 100 ms** (stricter than the roadmap's 200 ms) and fewer than any competitor |
| Fresh install → playing with a controller (PC + iPad, nothing preinstalled) | **under 2 minutes, under 10 taps/clicks**, no ports, no PIN typing, no account, no web admin page |
| Return visit: controller on → playing | **under 5 s** with the PC awake; **under 20 s** from PC asleep |
| Host GPU cost (game fps lost) | **equal or lower** |
| Phone/iPad battery per hour | **equal or lower** |
| Features that need an account or payment elsewhere (virtual display, 4:4:4/10-bit, co-op guests) | **free, no account** |

Where a competitor still wins a row, the phase report says so plainly, with a
plan to close it.

## What others make people do (to verify in M1, not assumed)

| Product | Known friction we design against |
|---|---|
| Moonlight + Sunshine | Install a host, open a web admin page, set a password, type a PIN to pair, install ViGEmBus separately; virtual display needs a fork (Apollo); stats are developer numbers |
| Parsec | Account required; some features (e.g. virtual display, higher colour modes) tied to paid tiers; cloud-brokered sign-in even on a LAN |
| Steam Link / Remote Play | Tied to Steam; desktop and non-Steam games are second-class |
| All | Lock screen / UAC handling varies; no honest "how laggy is it really" for normal people; moving a game to another screen means reconnecting |

## The ten magic moments

Each moment: what the person sees, how we build it, the target, and the gate.
Moments 1–5 are in Phase 3 scope; 6–10 are in scope with a go/no-go gate.

### 1. Pick up and play

- **Sees:** they turn on a controller next to the iPad (or TV-connected Mac, or
  phone). The Oyna device card for the PC lights up with **Play**; pressing the
  controller's Guide/PS button opens the session straight into game mode.
- **How:** viewer apps listen for controller connection while open (and from
  widgets/Control Center/Quick Settings tiles, native-experience §9.3); Guide
  press with a single trusted game host → connect with the warm path
  (pre-connect, resume token). Several hosts → a controller-navigable picker
  (D-pad + A), the only UI.
- **Target:** controller on → playing ≤ 5 s (PC awake).

### 2. Wake and play, including the lock screen

- **Sees:** the PC is asleep. Press Play (or Guide). The PC wakes, the lock
  screen appears in the stream, they unlock with their PIN on an on-screen
  keyboard or the controller, and UAC prompts during play show up and can be
  answered.
- **How:** Wake-on-LAN already exists on the Windows host
  (`crates/windows-host/src/wake.rs`). New: a small **Windows service
  (`oyna-win-svc`, LocalSystem)** that follows the input desktop
  (`OpenInputDesktop`/`SetThreadDesktop`) and runs capture + injection on the
  secure desktop (Winlogon, UAC), handing back to the user-session host when
  the user desktop returns. Same split as the Mac login-window helper (Phase 1
  plan 02). Credentials are never stored or typed by Oyna.
- **Target:** asleep → playing ≤ 20 s; lock screen and UAC visible and usable.
- **Gate:** spike G-S10 (secure-desktop capture with DXGI duplication from a
  service, NVENC session hand-over without a black gap > 500 ms).

### 3. Keep playing on another screen

- **Sees:** playing on the iPad, they tap **Move to Living Room TV** (or the
  Mac). The game continues on the other screen in about a second, with the same
  controller still player 1. The game never notices.
- **How:** Phase 2 session takeover / "Move here" + resume tokens; plan 03 slot
  map is keyed by a **pad identity** (controller serial hash or a viewer-chosen
  id), not by viewer, and the host keeps the virtual pad plugged for 5 s across a
  takeover. The controller re-pairs to the new viewer over Bluetooth only if
  the person moves it; otherwise the old viewer keeps forwarding it as a
  controller-only guest (P3).
- **Target:** switch ≤ 1 s, zero virtual-pad unplug events seen by XInput.

### 4. Friends join by scanning

**G-S9 update.** The [browser security review](../browser-watch-security.md) rejects the plain HTTP web tier proposed below. Browser control remains disabled. The view-only prototype uses a separate trusted origin and offers no data channel.

- **Sees:** a friend on the sofa scans a QR on the TV/panel/iPad screen with
  their phone camera. Their phone becomes a controller (player 2). No account,
  no permanent trust, it expires when the session ends.
- **How (two tiers):**
  - **With the Oyna app:** scan-to-pair QR ([scan-to-pair.md](../../design/scan-to-pair.md))
    with a new one-time **guest** offer: `ControllerOnly` (P3), session-scoped,
    never added to the device group.
  - **Without installing anything (stretch):** the QR opens a tiny controller
    web page served by the host on the LAN; the page talks to the host over a
    **WebRTC data channel** whose DTLS certificate fingerprint and a one-time
    token are carried in the QR, so the channel is authenticated even though
    the page loads over plain HTTP. Phone shows the on-screen gamepad of plan 06
    (web version), vibration via `navigator.vibrate`.
- **Gate:** spike G-S9 (web tier): threat-model review (page tampering on the
  LAN can at most inject controller input, which `ControllerOnly` + host
  approval contain), iOS Safari and Android Chrome support, input latency
  ≤ 15 ms p95 on 5 GHz. No-go keeps the app tier only.

### 5. Watch me play

- **Sees:** while playing on the iPad, they cast the same game to the classroom
  panel or TV for others to watch, with sound.
- **How:** the Phase 2 LAN multicast path (`crates/oyna-stream/src/multicast.rs`)
  carries the same encoded stream to spectators: **no extra encode, no extra
  GPU cost**. Spectators are view-only; the player's latency is unaffected
  (multicast is sent after the unicast datagrams of each frame).
- **Target:** player latency change ≤ 1 ms with 3 spectators.

### 6. Never freezes (game-mode grace)

- **Sees:** on bad Wi-Fi the picture may soften for a moment but never stops.
- **How:** in game mode no IDR is ever requested for recovery: intra-refresh
  waves and long-term reference (LTR) recovery (Phase 1 plan 07/11) repair
  loss; FEC is weighted to protect the frame being refreshed; **gap-aware
  pacing** learns periodic Wi-Fi outages (e.g. the Honor phone's Bluetooth
  coexistence gaps, ~200 ms every 0.6 s) from receiver reports and schedules
  retransmissions and FEC around the predicted gaps instead of into them.
- **Target:** no freeze > 100 ms at 3 % random loss; on the Honor phone with
  Bluetooth on, no freeze > 250 ms (today the vision accepts a visible drop).
- **Gate:** spike G-S11 (gap prediction accuracy ≥ 80 % on recorded traces;
  measured improvement or the pacing part is dropped).

### 7. Live latency, honestly

- **Sees:** a small, plain indicator — "Feels local", "Good", "Noticeable" —
  and, with Option-click/long-press, the real number split into network,
  decode, display.
- **How:** **input-to-photon tagging without a camera.** The host records
  which input `seq` was applied before each captured frame and sends it with the
  frame (one field in the frame header, game mode only). The viewer knows when
  that input left and when the frame was presented, so it measures
  input → our-pipeline → photon for every frame, all session long (the game's
  own render time is included only for the part that falls between injection
  and capture, and the label says so). Competitors show encoder/network stats;
  none measures what the player feels.
- **Uses:** the same number drives policy decisions in game mode (8) and the
  rig harness (13), and it is cross-checked against the camera method.
- **Target:** within ±3 ms of the camera measurement, p50.

### 8. Remembers each game

- **Sees:** the second time they play a game, it starts at the best quality it
  can sustain — no tuning, ever (principle "zero settings").
- **How:** the host keys a small local table by (game executable hash, viewer
  device, network type): last stable fps, resolution rung, bitrate, HDR, codec.
  Game mode starts from it instead of the generic default. Local only, never
  synced, cleared with "Forget this device" (privacy, Phase 1 plan 14).
- **Target:** steady state reached within 2 s of game start on a return visit
  (vs ~10–30 s of ABR convergence).

### 9. Feels like Oyna

- **Sees:** connecting a controller gives a short haptic pulse on it, the player
  number on its lights and a quiet dutar-family sound; the device card **grows
  into** the game session and shrinks back after (Bloom only on first game-mode
  start; Glide otherwise). The video itself never animates (brand rule).
- **How:** brand motion and sounds from the vision; `GCController.playerIndex`,
  `GCDeviceHaptics`, Android `VibratorManager`, `Gamepad.Vibration` on Windows.
- **Target:** reviewed against `DESIGN.md` and the Phase 1 accessibility plan
  (reduce motion → crossfades, sounds can be muted except access requests).

### 10. Colour that matches the PC

- **Sees:** text in games and on the desktop is as crisp as on the PC monitor,
  including red-on-black UI text that 4:2:0 smears.
- **How:** HEVC 4:4:4 (NVENC supports it) negotiated when the viewer's hardware
  decoder supports it and the link has headroom, used in desk mode and in
  game mode at ≤ 60 fps; 10-bit SDR to remove banding in dark scenes.
- **Gate:** decoder support per viewer (VideoToolbox, MediaCodec profiles,
  D3D11VA `HEVC_VLD_Main444`), measured bitrate cost; free, no account.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Head-to-head baseline: install Moonlight+Sunshine, Parsec, Steam Link on the rig; measure every row of "the bar" and the setup timeline (video-recorded, taps counted) | — | `docs/verification/phase-3-head-to-head-baseline.md` |
| M2 | Pick up and play (1) on all viewers | connect-flow tests; controller-navigable picker UI tests | ≤ 5 s ×10 |
| M3 | `oyna-win-svc` secure-desktop service (2), after G-S10 | service state-machine tests; desktop switch tests | lock screen, UAC, wake ×10 |
| M4 | Pad identity + slot persistence across takeover (3) | slot-map tests with takeover | iPad → Mac mid-game ×10, XInput unplug count 0 |
| M5 | Guest controller via app (4a); web tier (4b) after G-S9 | guest offer expiry/one-use tests; data-channel auth tests | friend's phone joins in < 15 s |
| M6 | Spectators via multicast (5) | — | latency change ≤ 1 ms with 3 spectators |
| M7 | Input-to-photon tagging (7) | header field vectors; viewer computation tests | ±3 ms vs camera |
| M8 | Per-game memory (8); game-mode grace incl. gap-aware pacing (6) after G-S11 | policy tests on recorded traces | loss rows of "the bar" |
| M9 | Polish (9), 4:4:4 (10); **final head-to-head** with every row | — | `docs/verification/phase-3-head-to-head.md`; phase cannot close unless "the bar" holds or the owner accepts a written exception |
