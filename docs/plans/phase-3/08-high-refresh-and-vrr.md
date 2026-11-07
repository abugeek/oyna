# 08 — High refresh: 120–240 fps and VRR

Decision G7 (120 fps target, 144–240 fps and VRR where possible). Spikes G-S2
(host) and G-S5 (Android). Dependencies: 09 (Apple renderers must be Metal
first), 02 (game mode raises the fps cap).

## Goal

Game mode streams at the viewer screen's refresh — 120 Hz on ProMotion and
high-refresh Android, up to 240 Hz on capable PC/Mac monitors — with frames
presented on arrival and, on VRR displays, the display refreshing on our frame.

**User-visible outcome:** on a 120 Hz iPad or a 240 Hz monitor the game looks as
fluid as locally; no judder from frame-rate mismatch.

**Non-goals:** frame interpolation/reprojection (Phase 1 plan 12 research);
raising desk-mode fps.

## Current state (verified)

- Windows host captures at the monitor refresh via Desktop Duplication; NVENC
  frame rate set from the chosen fps (`capture.rs:981`, `:1858`); VBV sized per
  fps (`vbv_buffer_bits`). Tauri offers 30–144 fps; the host README notes
  measured 19–21 ms client lag at 1440p120 HEVC.
- `crates/oyna-transport/src/abr.rs` already reasons about 120 fps decoder
  health.
- Viewers: Android vsync-aligned release (`VsyncAligner.kt`); Apple viewers on
  non-Metal paths (plan 09).

## Design

### Negotiation

- Viewer capability `"display": {"maxHz": n, "vrr": bool, "vrrMinHz": n}` from
  the screen showing the session (re-sent when the window moves screens).
- Host capability `"maxFps": n` = min(capture output refresh, encoder budget
  from G-S2 at the current resolution).
- Game mode fps = min(viewer `maxHz`, host `maxFps`, policy cap). If the host
  output refresh is lower (e.g. a 60 Hz monitor), plan 11's virtual display
  fixes it; until then the session says "Limited to 60 fps by the PC's display".

### Host

- Capture: Desktop Duplication delivers at the output refresh; at 240 Hz the
  `AcquireNextFrame` timeout and the pacing wake (`capture.rs:1501`) scale with
  the frame interval.
- Encoder: NVENC P1/P2 preset, ultra-low-latency tuning, no B-frames,
  `enableAsyncMode`, sub-frame (slice) output where enabled by Phase 1 plan 11;
  bitrate scales with fps by the policy; at 240 fps the policy may lower the
  resolution rung (`abr.rs`) before dropping fps (`Intent::Latency`).
- Pacing: send each frame's datagrams within ~25 % of the frame interval
  (microburst pacer already exists; budget scaled per fps).
- FEC/NACK: at ≥ 120 fps a NACK repair that arrives after the next frame is
  useless → NACK only within one frame interval; rely more on FEC (policy table
  per fps).

### Viewers

| Viewer | High refresh | VRR | Tearing |
|---|---|---|---|
| Windows (WinUI) | flip-model swap chain already presents on arrival | `DXGI_PRESENT_ALLOW_TEARING` in borderless full screen lets G-Sync/FreeSync follow our presents | allowed in game mode full screen (person can turn off) |
| Mac | `CAMetalLayer` with `displaySyncEnabled = false` (plan 09); ProMotion via `CAMetalDisplayLink` `preferredFrameRateRange` | ProMotion / adaptive-sync external displays follow presents | n/a (compositor) |
| iPad/iPhone | `CAMetalDisplayLink` with `preferredFrameRateRange(120,120,120)`; `CADisableMinimumFrameDurationOnPhone` in Info.plist | ProMotion adapts | n/a |
| Android | `Surface.setFrameRate(fps, FRAME_RATE_COMPATIBILITY_FIXED_SOURCE, CHANGE_FRAME_RATE_ALWAYS)`, `preferredDisplayModeId` for the highest mode at the current size; `MediaCodec` `KEY_OPERATING_RATE` = fps | per G-S5 | n/a |

- Decoder throughput check before offering an fps: viewers report
  `decodeFpsMax` per codec/resolution from a 1 s warm-up decode at session start
  (cached per device), so the policy never asks for frames the decoder cannot
  keep up with.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | `display` / `maxFps` capabilities; policy picks game fps | policy tests (mismatch, screen change, 60 Hz host) | — |
| M2 | Host: 240 Hz capture timing, NVENC settings per fps, NACK window per fps | unit tests on pacing budgets and VBV per fps | 1080p240 and 1440p144 sustained 10 min, encode p99 within budget |
| M3 | WinUI: tearing/VRR in full screen | — | PresentMon shows tearing flips; VRR monitor OSD follows the stream fps |
| M4 | Apple 120 Hz via `CAMetalDisplayLink` (after 09) | XCTest on frame-rate range setup | iPad at 120 fps: present-gap p99 ≤ 12.5 ms |
| M5 | Android 120 Hz | JVM tests on mode selection | phone and panel at their max: same check |
| M6 | Decoder warm-up and `decodeFpsMax` | unit tests | policy never exceeds the decoder on any rig device |

## Failure and recovery

- Viewer can't keep up (decode queue grows, `abr.rs` health) → step fps down one
  rung (240 → 144 → 120 → 60) before resolution in game mode; step up after 30 s
  stable.
- Host GPU busy with the game (encode time > 70 % of the frame interval for 1 s)
  → same down-step; report "PC is busy" in the stats overlay.
