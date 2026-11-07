# 13 — Verification, game compatibility and rollout

Roadmap process: design approved → small commits → measured on the rig → a
week of daily use → ship. Decision G13 (anti-cheat documented, not chased).

## Rig (owner, 2026-11-07)

| Device | Role |
|---|---|
| Windows PC, RTX 5070 | game host |
| HDR monitor on PC and/or Mac (MacBook XDR) | HDR checks |
| 120 Hz iPad/iPhone (ProMotion) | 120 fps + controllers + touch pad |
| 120 Hz Android (Honor phone, classroom panel) | 120 fps + controllers + touch pad |
| Mac (viewer) | Metal renderer, pointer lock |
| Xbox and PlayStation controllers | controllers, rumble, gyro |
| Wired Ethernet + 5 GHz + 2.4 GHz networks | latency rows |

Missing pieces to note in the report: a 240 Hz monitor (for the 240 fps row),
a VRR display check, an HDMI dummy plug as the fallback when plan 11 is not
ready.

## Measurements

| # | Row | Method |
|---|---|---|
| M0 | Baseline before any change: 120 fps glass-to-glass per viewer, present gaps, game fps cost | existing [latency-runbook.md](../../verification/latency-runbook.md) (camera + flash), `scripts/` present-gap analyser |
| 1 | Latency game mode 120 fps wired / 5 GHz per viewer | latency runbook, 240 fps camera |
| 2 | Latency 240 fps wired (Windows/Mac viewer on a 240 Hz screen) | same |
| 3 | Controller button → `XInputGetState` p95 | 03/04 probe with shared clock (Timing messages) |
| 4 | Rumble host → motor p95 | host stamps `Rumble` send; viewer stamps haptics call; 240 fps camera spot check |
| 5 | Frame pacing 10 min at 120 fps | present-gap p99, gaps > 50 ms |
| 6 | Game fps cost | one benchmark title, with and without Oyna, 3 runs each |
| 7 | Mode switch | 20 switches: no reconnect, no IDR, ≤ 1 s |
| 8 | HDR round trip | pattern PSNR, metadata dump, photos side by side |
| 9 | Game audio | click track + mic per viewer |
| 10 | Battery | 1 h at 120 fps on phone and iPad |
| 11 | Loss | 3 % / 10 % host loss injection in game mode: freezes, controller latency |
| 12 | Pointer lock accuracy | 360° turn distance vs local mouse (±2 %) |
| 13 | Head-to-head against Moonlight + Sunshine, Parsec, Steam Link | plan 14 "the bar": same rig, game, network; latency, loss freezes, setup time and taps (screen-recorded), GPU cost, battery |
| 14 | Live latency accuracy | in-app input-to-photon (14-M7) vs camera, ±3 ms p50 |

Records: `docs/verification/phase-3-*.md`, data in
`docs/verification/data/phase-3/`. Each row MEASURED / FAILED with numbers /
NOT MEASURED with a reason, as in Phase 2.

## Game compatibility table

`docs/verification/phase-3-game-compatibility.md`: per game — store, anti-cheat,
controller works, mouse aim works, HDR works, notes (Steam Input on/off). Owner
picks the list (design checklist); suggested mix: two controller-first games
(racing, platformer), two mouse-aim shooters (one with kernel anti-cheat, e.g.
Valorant, one without), one HDR showcase title, one emulator/Steam Big Picture.
Results are published as they are; no workarounds for anti-cheat (G13).

## Rollout

1. Each plan lands behind its feature flag (overview), default off until its
   rig check passes, then default on.
2. Pilot builds (Velopack channel on Windows, TestFlight for iOS/Mac,
   internal track for Android) to the owner first.
3. A week of evening play on the rig across all four viewers.
4. Phase report `docs/plans/phase-3/PHASE-REPORT.md` with every row; owner
   sign-off; roadmap Phase 3 status updated; legacy Apple renderer removed
   (09-M7).
5. If HDR (10) or the virtual display (11) are not ready, ship the rest as
   Phase 3 and those as 3.1 (design checklist).

## Progress tracking

`docs/plans/phase-3/PROGRESS.md` lists every milestone (01-M1 … 13) with status,
commit, and the verification record that proves it, updated with each merge.
