# Phase 1 plans: overview

Design and decisions: [../../design/phase-1-mac-mini-from-windows.md](../../design/phase-1-mac-mini-from-windows.md).
Every plan follows `AGENTS.md`. Owner decisions of 2026-10-31 are recorded in
the design's checklist: all-Rust host engine with an interim Swift wrapper,
login-window access blocks the phase, `CGVirtualDisplay` behind a flag,
Velopack on Windows, files to `~/Downloads/Oyna/`, Mac updater decided
at the end, a separate login-window helper identity, a separate WinUI identity
(not shared with Tauri), "sharp" = SSIM ≥ 0.98, and the Mac encoder ported
exactly before it is fixed.

## Plans

| # | Plan | Owner area | Gate |
|---|---|---|---|
| 01 | [macOS menu-bar host](01-macos-menu-bar-host.md) (Part A interim on Swift, Part B on Rust) | `macos-host/App` | none / 09 M5 |
| 02 | [Login-window helper and headless setup](02-login-window-helper-and-headless-setup.md) | `macos-host/App`, `crates/host` | S2; **blocks phase close** |
| 03 | [WinUI 3 shell and native session windows](03-winui3-shell-and-native-windows.md) | `crates/protocol`, `crates/viewer`, `crates/viewer-ffi`, `windows-app/` | S3 |
| 04 | [D3D11 video renderer and native audio](04-d3d11-video-renderer.md) | `crates/win-presenter`, `crates/viewer` | none |
| 05 | [Virtual display](05-virtual-display.md) | `crates/host-macos`, `crates/protocol` | S1 |
| 06 | [Input, clipboard and file drop](06-input-clipboard-and-file-drop.md) | `crates/protocol`, `crates/host`, `crates/viewer`, `windows-app/` | none |
| 07 | [Sharp text and intra-refresh](07-sharp-text-and-intra-refresh.md) | `crates/host`, `crates/host-macos`, `crates/windows-host`, `crates/viewer` | S4 |
| 08 | [Verification and rollout](08-verification-and-rollout.md) | `docs/verification/`, `scripts/` | n/a |
| 09 | [Rust host engine shared by Mac and Windows](09-rust-host-engine.md) | `crates/host`, `crates/host-macos`, `crates/host-ffi`, `crates/windows-host` | S5 |
| 10 | [Input over UDP, local cursor, Wi-Fi tuning](10-network-input-and-cursor.md) | `crates/protocol`, `crates/oyna-transport`, `crates/host`, `crates/viewer` | N1, N2 |
| 11 | [Slice pipelining, zero-copy present, VRR, encoder hints](11-pipeline-present-and-encoder-hints.md) | `crates/oyna-transport`, `crates/win-presenter`, hosts | P1–P3 |
| 12 | [Frontier research: reprojection, beam racing, GPU text layer, super-resolution](12-frontier-research.md) | viewer and hosts | R1–R4 gates; **Phase 1 scope** |
| 13 | [Security hardening](13-security-hardening.md) | all crates and apps | applies to every plan |
| 14 | [Privacy](14-privacy.md) | all apps, `crates/bonjour-discovery`, `crates/core` | applies to every plan |
| 15 | [Accessibility](15-accessibility.md) (English first, translation-ready) | `windows-app/`, `macos-host/App` | applies to every UI milestone |
| 16 | [One window per host display](16-multiple-displays.md) | `crates/protocol`, `crates/host`, `crates/viewer`, `windows-app/` | none |
| 17 | [Waking a sleeping Mac](17-wake-on-lan.md) | `crates/host-macos`, `crates/viewer`, `macos-host/App` | none |
| 18 | [Session continuity: fast resume, take over, Mac audio](18-session-continuity.md) | `crates/core`, `crates/device`, `crates/host`, `crates/viewer` | A1 |
| L1 | Tell local input from injected input on the Mac (event marker, tap permissions, cost) | 1 day | 20 SM1 |
| 19 | [Releases, update channels and rollback](19-releases-and-updates.md) | `windows-app/`, `crates/core`, `scripts/release` | none |
| 20 | [Sharing the Mac with someone in the room](20-shared-mac-use.md) | `crates/host`, `crates/host-macos`, `macos-host/App` | L1 |

## Spikes (time-boxed, throwaway code, results recorded before the gated work)

Spike code lives on a `spike/*` branch and is never merged. Each writes a
record in `docs/verification/phase-1-spike-<name>.md`.

| Spike | Question | Time box | Blocks |
|---|---|---|---|
| S1 | Does `CGVirtualDisplay` create, resize and destroy a display that ScreenCaptureKit captures on macOS 27 / M4? At the login window? | 2 days | 05 M1+ |
| S2 | Does a LoginWindow-session LaunchAgent running the app binary capture and inject with the user's TCC grants? (Escalation ladder in 02 if not.) | 2 days | 02 M1+ |
| S3 | Does `uniffi-bindgen-cs` generate working C# for UniFFI 0.32 objects, callbacks and async? Does it survive Native AOT? | 1 day | 03 M4+ |
| S4 | On the M4: keyframe ratio with `AllowTemporalCompression=false` vs `true`; does `EnableLTR` work for H.264 and HEVC with the low-latency encoder? | 1 day | 07 M1+ |
| S5 | Rust-only `SCStream` → `VTCompressionSession` → Annex-B via `objc2`: API coverage, no per-frame allocation, CPU vs the Swift host | 2 days | 09 M2+ |
| N1 | Which DSCP/WMM marking reaches the air (plain `IP_TOS` vs qWAVE); effect of Windows Wi-Fi media streaming mode | 1 day | 10 M4 |
| N2 | Does ECT(1)/L4S survive the home router; are CE marks readable on both OSes | 1 day | 10 M5 |
| P1 | Windows Composition Swapchain API presenting D3D11VA textures directly (NV12, immediate, MPO) per GPU vendor | 2 days | 11 M3 |
| P2 | HEVC 4:4:4 D3D11VA decode profiles and NVENC 4:4:4 encode on rig GPUs | 1 day | 11 M7 |
| P3 | NVENC sub-frame slice output timing; AMF/oneVPL partial output | 1 day | 11 M2 |
| A1 | ScreenCaptureKit audio capture unaffected by muting the Mac's output device (macOS 14 and 27) | 0.5 day | 18 SC4 |
| R1-S0, R2-S0, R3-M0 | Frontier probes (move-rect coverage, PresentMon flip mode, tile acceptance); run in stage 1 | 1–2 days each | 12 |
| R1–R4 | Frontier prototypes with go/no-go gates (plan 12), stage 9 | 1–3 weeks each | 12 |

## Dependency graph

Stages refer to the sequence table below.

```
Stage 0  07-M0 harness + baseline ───────────────────────────────► every measurement (08)
Stage 1  spikes S1–S5, N1–N2, P1–P3, R1-S0, R2-S0, R3-M0 ─────────► corrections to 02, 03, 05, 07, 09, 10, 11, 12
Stage 2  01-A1 ► A2 ► A3 ► A4 ► A5 ► A6 (interim app);  07-M1 in the Swift host
Stage 3  03-M1 crates/protocol ─────────────┬──────────────────────────────┐
                                            ▼                              ▼
Stage 4  09-M1 Windows host on crates/host ► 09-M2..M5 Rust Mac host (S5) ► 09-M6 ► 01-B1 ► 09-M7 (Swift host gone)
                                            │                              │   (07-M1 ported after parity)
Stage 5  03-M2/M3 crates/viewer ► 04-M1..M4 ► 03-M4 (S3) ► 03-M5/M6 ► 03-M7 ► 04-M5/M6 D3D11VA ► 04-M7 ► 03-M8
Stage 6  09-M9 Windows zero-copy ► 09-M8 AMF/oneVPL
Stage 7  10 (needs 03-M3, 09-M5) · 06 (M4 needs 09-M5, M5 needs 03-M7) · 05 (S1; M3 needs 03-M7)
         07-M2..M5 (needs 09-M5; M4 needs 09-M8) · 11 (needs 04-M6, 09-M9, 05-M2)
Stage 8  02-M1..M5 login window (S2 result; privilege split per 13-SEC5) ── required to close
Stage 9  12: R3 ► R1 ► R2 ► R4 (needs 03-M7, 04-M6, 09-M9, 10-M1, 11-M5); lawyer review before R1-M2/R2-M2 ship
Across   13-SEC1/SEC2 right after stage 3 · SEC3/SEC4 with each feature · SEC5 with 02 · SEC6 with 06 · SEC7 before WinUI daily use · SEC8/SEC9 at close
Across   14-PR1 logging + PR5 redaction before stage 0 data is collected · PR2/PR3 with plans 02/06 · PR4 before WinUI daily use · PR6 before going public
Across   15-AX1..AX5 with every UI milestone of 01, 02, 03, 06, 10, 14, 16, 17
Stage 10 08 close: rig matrix, comparisons, phase report, daily-use week
```

## Wire registry (every Phase 1 addition)

All additions are capability-gated; existing numbers are unchanged.

| Channel | Number | Name | Direction | Capability | Plan |
|---|---|---|---|---|---|
| OYN1 type | 20–25 | `FILE_OFFER`, `FILE_REPLY`, `FILE_DATA`, `FILE_CREDIT`, `FILE_CANCEL`, `FILE_DONE` | viewer ↔ host | `files` | 06 |
| OYN1 type | 26 | `VIEWPORT` (incl. mirror/extend flag, `refresh_mhz`) | viewer → host | `viewport` | 05, 11 |
| OYN1 type | 27 | `CURSOR_SHAPE` (incl. position-only flag) | host → viewer | `cursor` | 10 |
| OYN1 type | 28 | `INPUT_SEQ` (TCP mirror of UDP input) | viewer → host | `udpInput` | 10 |
| OYN1 control | 24 | `LTR_ACK` (TCP-only sessions) | viewer → host | `ltr` | 07 |
| OYN2 type | 7 | `LtrAck` (reserved today, first use) | viewer → host | `ltr` | 07 |
| OYN2 type | 11 | `VideoSlice` | host → viewer | `slices` | 11 |
| OYN2 type | 12 / 13 | `Input` / `InputAck` | viewer → host / host → viewer | `udpInput` | 10 |
| OYN2 type | 14 | `Cursor` | host → viewer | `cursor` | 10 |
| OYN2 type | 15 | `MotionHint` | host → viewer | `motionHints` | 12 R1 |
| OYN2 type | 16 | `Tiles` | host → viewer | `textLayer` | 12 R3 |
| Capabilities JSON | — | `files`, `viewport` (`modes`), `ltr`, `refine`, `udpInput`, `cursor`, `slices`, `motionHints`, `textLayer`, `advKey`, `clipboardSensitive`, `layoutSync`, `multiDisplay`, `wake` (trusted sessions only), `resume`, `takeover`, `hostState`, `app` (version, protocol level, release date); `hevc444` as an entry in `codecs` | host → viewer | — | 05–07, 10–12, 14, 16, 17 |
| Message fields | — | plan 10 input/cursor carry `stream_id`; key events carry `hid_usage`; OYN2 keys per stream via HKDF label `oyna opv2 stream N` | — | — | 10, 16 |
| OYN1 type | 29 | `ADV_KEY` (trusted sessions only) | host ↔ viewer | `advKey` | 14 |
| OYN1 type | 30 | `KEYBOARD_LAYOUT` | viewer → host | `layoutSync` | 06 |
| OYN1 type | 31 / 32 / 33 | `STREAM_OPEN` / `STREAM_ACK` / `STREAM_CLOSE` | viewer ↔ host | `multiDisplay` | 16 |
| OYN1 type | 34 / 35 | `RESUME_TOKEN` / `RESUME` | host → viewer / viewer → host | `resume` | 18 |
| OYN1 type | 36 | `HOST_STATE` (local input active, curtain) | host → viewer | `hostState` | 20 |
| OYN1 control | 25 | `SET_CURTAIN` | viewer → host | `hostState` | 20 |
| Hello ack status | 4 | `IN_USE` (trusted requesters only) | host → viewer | `takeover` | 18 |
| Hello flag | `0x08` | `TAKEOVER` (`0x01`, `0x02`, `0x04` already used) | viewer → host | `takeover` | 18 |
| OYN1 type 14 flag | `0x01` | `SENSITIVE` clipboard item | host → viewer | `clipboardSensitive` | 14 |
| mDNS TXT | — | `rid` (rotating, resolvable by trusted devices), `role`, `state`, protocol range; no name, uuid or `mid` | host | — | 02, 14 |

## New crates

| Path | Package | Kind | Plan |
|---|---|---|---|
| `crates/protocol` | `oyna-protocol` | sans-IO OYN1 + new message codecs | 03, 05, 06, 10, 12 |
| `crates/viewer` | `oyna-viewer` | tokio viewer session engine | 03, 04, 06, 10 |
| `crates/viewer-ffi` | `oyna-viewer-ffi` (`oyna_viewer.dll`) | UniFFI for C# | 03 |
| `crates/win-presenter` | `oyna-win-presenter` | D3D11/D3D11VA presenter | 04, 11 |
| `crates/bitstream` | `oyna-bitstream` | H.264/HEVC/AV1 header parsing | 04 |
| `crates/host` | `oyna-host-engine` | shared host engine | 09 |
| `crates/host-macos` | `oyna-host-macos` | macOS backends + Rust `oyna-host` CLI | 09 |
| `crates/host-ffi` | `oyna-host-ffi` (`liboyna_host_ffi.a`) | UniFFI for the Mac app | 09 |
| `crates/tilecodec` | `oyna-tilecodec` | R3 reference format | 12 |

## Recommended sequence

Owner decisions (2026-10-31): foundations before features; the Rust host
engine is the first big track after `crates/protocol`; only the Windows host's
move onto the engine precedes the Mac backend; every spike runs up front;
login-window access is spiked early and built later; frontier prototypes start
once the WinUI viewer and the Rust hosts work; desk research for plan 12 runs
in a separate session meanwhile; Tauri gets bug fixes only. Written for one
person working in order; stages, not dates.

| Stage | Work | Why here |
|---|---|---|
| 0 Baseline | 07-M0 harness and baseline numbers on today's code; `MediaPathStats` counters wired into the existing hosts/viewer where cheap | Every later change is measured against this |
| 1 Spikes | S1 virtual display, S2 login window (+ escalation ladder if it fails), S3 C# bindings, S4 VideoToolbox, S5 Rust Mac capture, N1 Wi-Fi marking, N2 ECN, P1 Composition Swapchain, P2 HEVC 4:4:4, P3 encoder slices, A1 audio-while-muted, L1 local-input detection, and the frontier probes R1-S0 (move-rect coverage), R2-S0 (PresentMon flip mode), R3-M0 (tile acceptance on real screenshots); plan corrections committed | Cheapest moment to change designs |
| 2 Interim daily use | 01-A1..A6 (menu-bar app on the Swift host, start at login); 07-M1 encoder fix in the Swift host (bug fix) | The Mac mini is usable every day from Tauri while foundations are built |
| 3 Protocol | 03-M1 `crates/protocol` | Everything in Rust builds on it |
| 4 Host engine | 09-M1 (Windows host onto `crates/host`), then 09-M2..M5 Rust Mac backend to parity (S5 design), 09-M6 host-ffi, 01-B1 app on the Rust engine, 09-M7 Swift host deleted; 07-M1 applied in the Rust port after parity | The primary host reaches its final architecture first |
| 5 Viewer | 03-M2/M3 viewer extraction (Tauri moves onto `crates/viewer` with new features off), 04-M1..M4, 03-M4..M7 (WinUI → Mac usable daily), 04-M5/M6 `crates/bitstream` + direct D3D11VA, 04-M7 counters, 03-M8 Velopack | Native viewer on the final architecture |
| 6 Windows host completion | 09-M9 zero-copy pass, 09-M8 AMF and oneVPL | After the Mac reached parity (owner decision) |
| 7 Features | 10 (UDP input, local cursor, Wi-Fi), 06 (Ctrl/Cmd, clipboard, file drop), 05 (virtual display, mirror/extend), 07-M2..M5 (refinement, LTR, intra-refresh), 11 (slices, zero-copy present, VRR, encoder hints) | Built once, on the final engine and viewer |
| 7b More features | 06-M1b layout sync, 16 (several display windows), 17 (wake), 18 (fast resume, take over, Mac mute), 19-RL1 (versions), 20 (local input first, privacy curtain) | Same final engine and viewer |
| 8 Login window | 02-M1..M5 on the Rust engine, using the S2 result or the escalation ladder | De-risked in stage 1, built on the final engine |
| 9 Frontier | 12: R3 → R1 → R2 → R4 prototypes (designs sharpened by the desk-research notes), then production milestones for each "go" | Needs the native viewer and engine to measure honestly |
| Release track | 19-RL2/RL3 (channels, signed feed, rollback) before WinUI daily use with 13-SEC7; RL4 with every data-format change | |
| Across stages: security | 13-SEC1/SEC2 (plaintext removed) right after stage 3 so no new code depends on it; SEC3/SEC4 with each feature; SEC5 with plan 02; SEC6 with plan 06; SEC7 before daily use of WinUI; SEC8/SEC9 at close | |
| 10 Close | 08: rig matrix, head-to-head comparisons, phase report, daily-use week, owner sign-off | |

Why this order:

1. **Measure first.** Baseline numbers and counters exist before any change.
2. **Spikes up front.** Every uncertain API is answered before designs harden.
3. **Interim app early.** Daily use starts while foundations are built; its UI
   is kept for the Rust engine.
4. **Foundations before features.** Protocol, host engine and viewer reach
   their final shape first, so every feature lands once.
5. **Host before viewer.** The primary host carries most of the media-path
   work; the Tauri viewer keeps working meanwhile.
6. **Frontier last among builds.** Prototypes measured on the final pipeline
   are trustworthy; built earlier they would be built twice.

### Tauri during Phase 1

Bug fixes only (owner decision). From 03-M3 it runs on `crates/viewer`, which
gets a per-client `ViewerFeatures` config; Tauri keeps every Phase 1 feature
off (UDP input, local cursor, file drop, viewport, LTR acks, slices, motion
hints, text layer), so its behaviour stays as today and it remains a stable
reference viewer.

## First three commits

Spikes run first on throwaway `spike/*` branches and are not commits on this
line; their records land as docs. The first three production commits:

1. **`scripts: measurement harness for idle traffic, text sharpness and freezes`**
   (07-M0). `scripts/text-sharpness/{workload.html, ssim.py}`,
   `scripts/idle-traffic.ps1`, a present-gap analyser for freezes, and a debug
   `--dump-frame-on-idle` flag in the Swift host. No behaviour change in normal
   runs. Check: script self-tests on recorded fixtures; baseline numbers for
   today's Tauri viewer and Swift/Windows hosts recorded in
   `docs/verification/data/phase-1/baseline/`.
2. **`macos-host: split OynaHostKit library from the CLI`** (01-A1). Move
   every file except `main.swift` into `Sources/OynaHostKit`, make the types
   the CLI uses `public`, leave `main.swift` as the CLI. No behaviour change.
   Check (local): `macos-host/build.sh`, then `--help`, `--encodetest`, `--selftest`;
   on the rig, the Tauri viewer streams from the CLI host as before.
3. **`macos-host: route prompts through a HostPrompter seam`** (01-A2). Replace
   the `readLine` pairing prompt and `osascript` consent with a callback whose
   CLI implementation is the moved original code. Check: `--pair-device`,
   `--pair-typed`, `--accept-one-off` and `--require-consent` behave as in the
   Phase 0 verification record.

`crates/protocol` (03-M1) follows once the interim app (01-A3..A6) is in daily use.

## Feature flags

| Flag | Where | Default in Phase 1 |
|---|---|---|
| Debug setting "Engine: Swift / Rust" | Mac app | Swift until 09 M5, then Rust; removed in 09 M7 |
| `--virtual-display` / app setting "Match viewer window" | Rust Mac host | off until S1 + 05 rig pass |
| `--login-window` | Mac app binary (set by LaunchAgent only) | n/a |
| `--refine` / `--no-refine` | Rust hosts | on after 07-M2 rig pass |
| `--ltr` | Rust Mac host | off until 07-M3 rig pass |
| `--intra-refresh` | Windows host | off |
| `OYNA_WINUI_FASTINPUT` | WinUI app | off (C ABI input path, only if needed) |
| `--reproject`, `--beam-race`, `--text-layer`, `--super-res` | viewer/hosts (plan 12) | off until each gate passes |
| Settings "Lowest latency (VRR)", "Reduce Wi-Fi stutter" (Mac AWDL) | viewer / Mac app | VRR on in full screen when supported; AWDL opt-in |
| Capabilities JSON (see the wire registry) | host → viewer | advertised only when the host feature is on |

## Shared verification matrix

Owner decision: no new CI jobs; checks run locally before each commit, and
hardware tests, the performance gate, fuzzing and `cargo-deny` run in the
nightly rig job (plan 08, "Testing strategy"). Every milestone lists its own
checks; these run locally before a commit for what changed.

| Check | Command | Applies to |
|---|---|---|
| Rust format | `cargo fmt --all -- --check` | every Rust change |
| Rust lint | `cargo clippy --workspace --all-targets -- -D warnings` | every Rust change |
| Rust tests | `cargo test --workspace --exclude oyna-tauri` | every Rust change |
| UI | `npm --prefix ui run typecheck`, `npm --prefix ui run lint`, `npm --prefix ui run build` | any `ui/` change |
| IPC | `npm run check:ipc` | any `src-tauri/` or `ui/src/types/ipc.ts` change |
| Swift Mac host (until 09 M7) | `macos-host/build.sh`; `oyna-host --encodetest --seconds 2`; `--selftest --seconds 2` | any `macos-host/Sources` change |
| Rust Mac host (from 09 M2) | `cargo build -p oyna-host-macos --release`; same `--encodetest`/`--selftest` | any `crates/host*` change |
| Mac app | `xcodegen` + `xcodebuild -scheme OynaHostApp build` | any `macos-host/App` change |
| WinUI | `dotnet build windows-app/Oyna.WinUI.sln -c Release` | any `windows-app/` change |
| Apple core | `swift test --package-path apple-client-core` | any shared Swift change |

Rig (from `architecture.md`): Windows PC (Ryzen 7 9800X3D, RTX 5070), Mac mini
M4 macOS 27.2 at 2560×1440, Honor phone, iPhone, iPad; a throttled 2.4 GHz
profile (`clumsy` on Windows or `tc netem` on a Linux bridge). Targets and how
each is measured: plan 08.

## Review (owner decision, 2026-10-31)

Every milestone gets an automated code review (the `code-review` skill at the
level the milestone warrants) before it is considered done. The owner
personally reviews only the risky areas: anything touching the wire format
(`crates/protocol`, `crates/oyna-transport` packet/crypto code), TLS,
pairing and trust (`crates/core`, `crates/device`), privileged or root code
(the privileged daemon, the login-window helper), file handling (plan 06
receiver and file sinks) and the security/privacy rules (plans 13, 14). Commit
messages for those carry `[owner-review]` so they are easy to find.

## Media-path rules for every plan

All capture, encode, decode and present work follows
[../../design/gpu-media-path.md](../../design/gpu-media-path.md): frames stay
on the GPU, no GPU copies outside the exception register, hardware codecs at the
lowest public level, the bitstream written once per side, present on arrival,
no allocation per frame, and the `MediaPathStats` counters prove it.

## Compatibility rules for every plan

- OYN1, OYN2, OPA1, OPA2 bytes do not change for existing packet types; the
  Rust Mac host is byte-compatible with the Swift host (09 parity gate).
- New OYN1 packet types (20–28), control command 24, and new OYN2 packet
  types (11–16) are sent **only** after the peer advertised the matching
  capability; the Swift host disconnects on unknown OYN1 types and OYN2 parsing
  rejects unknown types.
- Phase 1 closes only when every plan, including the four plan 12 ideas, has
  shipped or the owner has ruled on a failed gate.
- The Swift host is frozen: bug fixes only, never new wire features.
- The Tauri IPC table changes only where a plan says so, and `npm run check:ipc` passes.
- Tauri keeps building and streaming at every commit; it is the reference viewer.
