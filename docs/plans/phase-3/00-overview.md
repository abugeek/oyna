# Phase 3 plans: overview

Design and decisions: [../../design/phase-3-game-mode.md](../../design/phase-3-game-mode.md)
(owner decisions G1–G14 of 2026-11-07; proposals P1–P8 awaiting approval).
Every plan follows `AGENTS.md`, `CLAUDE.md` and
[gpu-media-path.md](../../design/gpu-media-path.md). Each milestone is one or a few
small commits that pass `cargo fmt --all -- --check`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo test --workspace --exclude oyna-tauri`,
`npm run check:ipc`, and the platform builds it touches.

## Plans

| # | Plan | Owner area | Gate |
|---|---|---|---|
| 01 | [Phase 2 close-out (Milestone 0)](01-phase-2-close-out.md) | Android, WinUI, `crates/viewer`, `docs/verification` | none; **first** |
| 02 | [Game mode state and policy](02-game-mode-state-and-policy.md) | `crates/protocol`, `crates/stream-policy`, `crates/host`, `crates/windows-host`, viewers | 03-M1 |
| 03 | [Game input wire: relative, gamepad, rumble, lifecycle](03-game-input-wire.md) | `crates/protocol`, `crates/oyna-transport`, `crates/host`, `crates/viewer` | none |
| 04 | [Windows host: virtual controllers via ViGEmBus](04-windows-host-virtual-controllers.md) | `crates/host`, `crates/windows-host`, `windows-app/packaging` | G-S1, 03-M1 |
| 05 | [Physical controllers on every viewer](05-viewer-controllers.md) | `windows-app`, `macos-host/App`, `ios-client`, `android-client`, `apple-client-core` | 03-M2, 04-M2 |
| 06 | [On-screen gamepad with editor](06-on-screen-gamepad.md) | `android-client`, `ios-client` | 05 (shared mapping) |
| 07 | [Pointer lock and relative mouse everywhere](07-pointer-lock.md) | all viewers, `crates/host`, `crates/windows-host` | G-S6, 03-M1 |
| 08 | [High refresh: 120–240 fps and VRR](08-high-refresh-and-vrr.md) | `crates/windows-host`, `crates/oyna-transport`, `crates/stream-policy`, viewers | G-S2, 09 on Apple |
| 09 | [Native renderers](09-native-renderers.md) | `apple-client-core`, `macos-host/App`, `ios-client`, `android-client`, `crates/win-presenter` | G-S4 |
| 10 | [HDR10 end to end](10-hdr10.md) | `crates/windows-host`, `crates/protocol`, all presenters | G-S3, G-S4, G-S5, 09 |
| 11 | [Windows virtual display (IddCx)](11-windows-virtual-display.md) | new `windows-driver/`, `crates/windows-host`, packaging | G-S7 (signing) |
| 12 | [Low-latency game audio](12-game-audio.md) | `crates/host`, `crates/windows-host`, viewer audio | G-S8 |
| 13 | [Verification, compatibility and rollout](13-verification-and-rollout.md) | `docs/verification`, `scripts` | n/a |
| 14 | [Beyond the competition: the bar and the magic moments](14-beyond-the-competition.md) | all apps, `crates/host`, `crates/windows-host`, new `oyna-win-svc` | G-S9..G-S11 per moment; **gates the close** |

Plans 13–15 of Phase 1 (security, privacy, accessibility) still apply to every
milestone here: new messages are fuzzed (`fuzz/`), new permissions appear in the
host's device list, and every new control has an accessible name and keyboard
path.

## Spikes (time-boxed, throwaway code, results recorded before gated work)

Spike code lives on `spike/*` branches and is never merged. Each writes
`docs/verification/phase-3-spike-<name>.md` with numbers and a go/no-go.

| Spike | Question | Time box | Blocks |
|---|---|---|---|
| G-S1 | ViGEmBus on the rig PC (Windows 11, RTX 5070): install path (signed MSI, silent?), reboot need, coexistence with Steam Input and a physical pad; latency from our `update()` call to `XInputGetState` change; rumble callback latency; the Rust client (`vigem-client` crate or direct IOCTLs) and its licence under `deny.toml` | 2 days | 04 |
| G-S2 | NVENC at high refresh: per-frame encode time and fps for HEVC 8/10-bit at 1080p240, 1440p144, 1440p240, 4K120 on the RTX 5070 with the current registered-texture path; does Desktop Duplication deliver 240 frames/s on a 240 Hz output; GPU cost to the game (fps with and without Oyna in one benchmark title) | 2 days | 08, 10 |
| G-S3 | HDR capture: `IDXGIOutput5::DuplicateOutput1` with `R16G16B16A16_FLOAT` on an HDR monitor; a scRGB → BT.2020 PQ P010 compute/pixel shader; NVENC HEVC Main10 with `P010`/`ABGR10` input; HDR10 SEI (mastering display, MaxCLL/MaxFALL); decodes correctly in VideoToolbox and MediaCodec | 3 days | 10 |
| G-S4 | Apple presentation: on macOS 27 and iPadOS, VideoToolbox 10-bit (`x420`) and 8-bit (`420v`) output → (a) `CVMetalTextureCache` + `CAMetalLayer`, (b) `CALayer.contents = IOSurface`; EDR (`wantsExtendedDynamicRangeContent`, `itur_2100_PQ`); `CAMetalDisplayLink` at 120 Hz; present-to-photon latency of each | 3 days | 09, 10 |
| G-S5 | Android HDR and high refresh on the Honor phone and the classroom panel: `Display.getHdrCapabilities`, HEVC Main10 HDR10 decode to `SurfaceView`, `Surface.setFrameRate(120, FIXED_SOURCE)`, `preferredDisplayModeId`; what each device actually does | 2 days | 08, 10 |
| G-S6 | Pointer lock: iPadOS `prefersPointerLocked` + `GCMouse` raw deltas (full screen vs Stage Manager); Android `requestPointerCapture` with a Bluetooth mouse; macOS `CGAssociateMouseAndMouseCursorPosition(false)` + raw `NSEvent` deltas; on the Windows host, does `SendInput(MOUSEEVENTF_MOVE)` reach Raw-Input games 1:1 with "Enhance pointer precision" on and off | 2 days | 07 |
| G-S7 | Virtual display readiness: EV certificate and Partner Center attestation status; IddCx 1.10 sample driver signed and installed on the rig; HDR (FP16) and 240 Hz modes; Desktop Duplication / WGC capture of it | 3 days, after signing is in hand | 11 |
| G-S9 | Guest controller without the app: host-served page + WebRTC data channel authenticated by a DTLS fingerprint and one-time token in the QR; iOS Safari / Android Chrome; latency; threat-model review | 3 days | 14-M5 (web tier) |
| G-S10 | Secure desktop: a LocalSystem service following the input desktop, Desktop Duplication + injection on Winlogon/UAC, hand-over to the user-session host without a black gap > 500 ms | 3 days | 14-M3 |
| G-S11 | Gap-aware pacing: predict periodic Wi-Fi outages from receiver reports (≥ 80 % accuracy on recorded Honor traces) and measure freezes with FEC/retransmits scheduled around them | 2 days | 14-M8 |
| G-S8 | Opus at 10 ms and 5 ms frames with the pure-Rust `opus-rs` encoder: supported? CPU cost; decoder support on Android (`OpusAudioDecoder.kt`), iOS, WinUI | 1 day | 12 |

## Order of work (stages)

| Stage | Work | Why |
|---|---|---|
| 0 Close Phase 2 | 01 (all milestones) | Game mode builds on the Phase 2 transport and Android client; unmeasured rows would hide regressions |
| 1 Spikes + baseline | G-S1..G-S6, G-S8..G-S11 in parallel where hardware allows; 13-M0 baseline numbers (current 120 fps latency per viewer, pacing, game fps cost); **14-M1 head-to-head baseline** against Moonlight + Sunshine, Parsec, Steam Link | Answer uncertain APIs before designs harden; know exactly what we must beat |
| 2 Foundations | 03-M1..M3 (wire), 02-M1..M3 (mode state), 04-M1..M4 (ViGEm) | Every viewer feature lands once, on the final wire |
| 3 First playable | 05 (controllers on all viewers), 07 (pointer lock) | A physical pad and a locked mouse from every viewer, at today's frame rates |
| 4 Smooth | 09 (native renderers), then 08 (120–240 fps, VRR) | Renderers first: 240 fps on a `CGImage` path would be built twice |
| 5 Touch and sound | 06 (on-screen gamepad), 12 (game audio), 02-M4/M5 (auto detection) | Needs the controller path from stage 3 |
| 6 Picture | 10 (HDR10); 11 (IddCx) as soon as G-S7 passes | Most uncertain, least blocking; may ship as 3.1 (checklist) |
| Across stages: magic | 14-M2 (pick up and play) after stage 3; 14-M4 (move screens) and 14-M7 (live latency) with stage 4; 14-M3 (lock screen/UAC), 14-M5 (friends join), 14-M6 (spectators), 14-M8 (grace, per-game memory) with stage 5; 14-M9 polish + 4:4:4 with stage 6 | Each moment lands as soon as its foundation exists |
| 7 Close | 13: rig matrix, compatibility table, a week of evening play; **14-M9 final head-to-head — the phase cannot close unless "the bar" holds**; phase report | |

## First three commits

1. **`protocol: relative and gamepad UDP input kinds`** (03-M1). Add
   `InputEvent::Relative { total_dx, total_dy, buttons }` (kind 4) and
   `InputEvent::Gamepad { pad, buttons, lt, rt, lx, ly, rx, ry }` (kind 5) to
   `crates/protocol/src/input_udp.rs`, with encode/decode, length checks,
   round-trip tests and test vectors; extend the fuzz target. No sender uses
   them yet, and peers without the `udpInput` version 2 capability never get
   them. Check: `cargo test -p oyna-protocol`, fuzz smoke run.
2. **`host: GamepadSink trait and running-total relative input`** (03-M2,
   04-M1). `crates/host/src/backend.rs` gains `GamepadSink` (`attach`,
   `update`, `detach`, rumble callback) with a no-op default; the session
   applies `relative` events as `total − last_applied` and routes `gamepad`
   events and OYN1 type 16 to the sink instead of only logging. Check: unit
   tests with a recording sink (loss, duplicate, reorder, wraparound of totals).
3. **`scripts: game-mode measurement harness`** (13-M0). Controller-latency
   probe (viewer stamps a button press with the shared clock; host stamps the
   `XInputGetState` change), present-gap analyser at 120/240 fps, and a
   "game fps cost" runner. Baselines recorded in
   `docs/verification/data/phase-3/baseline/`.

## Feature flags

Each feature is negotiated in capabilities and can be disabled on either side
for diagnosis:

| Flag | Default | Effect when off |
|---|---|---|
| `OYNA_GAME_MODE=0` | on | Never enter game mode; desk policy only |
| `OYNA_VIGEM=0` | on | Host does not advertise `gamepad`; pads ignored |
| `OYNA_UDP_GAME_INPUT=0` | on | Relative and gamepad on TCP (OYN1 4 / 16) only |
| `OYNA_MAX_FPS=<n>` | display max | Caps the negotiated frame rate |
| `OYNA_HDR=0` | on | Host never offers HDR; SDR as today |
| `OYNA_APPLE_RENDERER=legacy` | metal | Mac/iOS use the old `CGImage` / `AVSampleBufferDisplayLayer` path (kept until 13 signs off) |
| `OYNA_GAME_AUDIO_FRAME_MS=<20,10,5>` | 10 | Opus frame size in game mode |

Viewers expose the same switches in a hidden diagnostics section, not in the
normal settings.
