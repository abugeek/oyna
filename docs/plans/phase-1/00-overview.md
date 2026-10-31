# Phase 1 plans: overview

Design and decisions: [../../design/phase-1-mac-mini-from-windows.md](../../design/phase-1-mac-mini-from-windows.md).
Every plan follows `AGENTS.md`. Owner decisions of 2026-10-31 are recorded in
the design's checklist: all-Rust host engine with an interim Swift wrapper,
login-window access blocks the phase, `CGVirtualDisplay` behind a flag,
Velopack on Windows, files to `~/Downloads/OrchardPane/`, Mac updater decided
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
| 10 | [Input over UDP, local cursor, Wi-Fi tuning](10-network-input-and-cursor.md) | `crates/protocol`, `crates/orchard-transport`, `crates/host`, `crates/viewer` | N1, N2 |
| 11 | [Slice pipelining, zero-copy present, VRR, encoder hints](11-pipeline-present-and-encoder-hints.md) | `crates/orchard-transport`, `crates/win-presenter`, hosts | P1–P3 |
| 12 | [Frontier research: reprojection, beam racing, GPU text layer, super-resolution](12-frontier-research.md) | viewer and hosts | R1–R4 gates; **Phase 1 scope** |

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
| R1–R4 | Frontier prototypes with go/no-go gates (plan 12) | 1–3 weeks each | 12 |

## Dependency graph

```
01-A1 kit split ─► 01-A2 prompter seam ─► 01-A3 app ─► 01-A4 login item ─► 01-A5/A6   (interim daily use)
                                                         │
03-M1 crates/protocol ─┬─► 03-M2/M3 crates/viewer ─► 03-M4 viewer-ffi (S3) ─► 03-M5/M6 WinUI shell
                       │              │                                                 │
                       │   04-M1 win-presenter ─► 04-M2 composition ─► 04-M3/M4 ───────►03-M7 session window
                       │                                                                 │
                       └─► 09-M1 crates/host (Windows host on it) ─► 09-M2..M4 host-macos (S5)
                                     │                                   │
                                     │                                   ▼
                                     │                     09-M5 parity ─► 01-B1 app on Rust ─► 09-M6/M7 delete Swift host
                                     │                                   │
                                     ▼                                   ├─► 02-M1..M5 login window (S2) ── phase close
            06-M3 files protocol ─► 06-M4 host receiver ◄────────────────┤
            03-M7 ─► 06-M1 Ctrl/Cmd, 06-M2 clipboard, 06-M5 Explorer drop
                                                                         ├─► 05-M1..M4 virtual display (S1; 05-M3 needs 03-M7)
S4 ─► 07-M1 encoder fix (Swift now, Rust after parity) ─► 07-M2 refinement ─► 07-M3 LTR ─► 07-M4 NVENC ─► 07-M5
07-M0 harness ─► every measurement in 08
```

## Recommended sequence

Rough order, not commitments; the owner chose the longer, cleaner path.

| Stage | Mac track | Windows track |
|---|---|---|
| 1 | 01-A1..A3; spikes S2, S4, S5 | 03-M1; spike S3 |
| 2 | 01-A4..A6 (daily use starts); 07-M0, 07-M1 in the Swift host | 03-M2, 03-M3 (Tauri on `crates/viewer`) |
| 3 | 09-M1 (Windows host onto `crates/host`) | 04-M1, 04-M2, 03-M4 |
| 4 | 09-M2, 09-M3 | 03-M5, 03-M6, 04-M3, 04-M4 |
| 5 | 09-M4, 09-M5 parity | 03-M7, 06-M1, 06-M2 (WinUI → Mac usable daily) |
| 6 | 01-B1, 09-M6, 09-M7 (Swift host deleted); 07-M1 in Rust | 06-M3, 03-M8 (Velopack) |
| 7 | 02 (S2 result or escalation ladder); 05-M1, 05-M2 | 06-M4, 06-M5, 06-M6; 05-M3 |
| 8 | 07-M2, 07-M3, 05-M4 | 07-M4; 04-M5, 04-M6 (`crates/bitstream`, direct D3D11VA) |
| 8b | | 09-M9 (Windows host zero-copy), 09-M8 (AMF and oneVPL encoders), 04-M7 (counters) |
| 8c | 10-M1..M5 (input over UDP, local cursor, Wi-Fi) | 10-M2..M4 on WinUI; 11-M1..M8 |
| 8d | 12: R3 → R1 → R2 → R4 prototypes and, for each "go", production milestones | |
| 9 | 08: rig matrix, phase report, daily-use week | |

Why this order:

1. **Interim wrapper first (owner decision).** The Tauri viewer already streams
   from the Swift host; a menu-bar app that starts with the Mac is usable every
   day while the Rust engine is built. Its UI is kept for the Rust engine.
2. **`crates/protocol` before anything else in Rust.** The viewer extraction,
   the host engine and every new wire feature build on it.
3. **Windows host onto `crates/host` before the Mac backend.** The engine is
   extracted from working Rust code first and proven behaviour-neutral; the Mac
   backend then plugs into a tested engine.
4. **New features after the engine.** Virtual display, file receive,
   refinement and LTR are built once in `crates/host` and never in the frozen
   Swift host.
5. **Gated work after its spike.** 02, 05, 09 M2+ and the LTR half of 07 depend
   on behaviour no document guarantees. 02 must succeed before the phase closes.

## First three commits

1. **`macos-host: split OrchardHostKit library from the CLI`** (01-A1). Move
   every file except `main.swift` into `Sources/OrchardHostKit`, make the types
   the CLI uses `public`, leave `main.swift` as the CLI. No behaviour change.
   Check: `macos-host/build.sh`, CI's `--help`, `--encodetest`, `--selftest`;
   on the rig, the Tauri viewer streams from the CLI host as before.
2. **`crates/protocol: shared OPV1 framing and constants`** (03-M1). New
   Tauri-free crate with packet types, header encode/decode, hello/ack/control/
   clipboard/capabilities codecs and golden byte vectors cross-checked with the
   current Rust and Swift encoders. `crates/windows-host/src/protocol.rs`
   re-exports it. Wire bytes unchanged. Check: `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace --exclude orchardpane-tauri`, `npm run check:ipc`.
3. **`crates/host: engine traits and admission moved out of windows-host`**
   (first step of 09-M1). New `crates/host` with the backend traits
   (`DisplaySource`, `FrameSink`, `InputSink`, `AudioSource`, `Clipboard`,
   `Advertiser`, `HostPrompter`, `HostObserver`) and the admission logic (viewer
   slots, busy ack, view-only, one-off control delay) moved from
   `crates/windows-host/src/host.rs` with unit tests on fake backends; the
   Windows host calls it. Behaviour-neutral. Check: workspace fmt/clippy/tests;
   Phase 0 Windows-host flows on the rig (Tauri, Honor, iOS).

## Feature flags

| Flag | Where | Default in Phase 1 |
|---|---|---|
| Debug setting "Engine: Swift / Rust" | Mac app | Swift until 09 M5, then Rust; removed in 09 M7 |
| `--virtual-display` / app setting "Match viewer window" | Rust Mac host | off until S1 + 05 rig pass |
| `--login-window` | Mac app binary (set by LaunchAgent only) | n/a |
| `--refine` / `--no-refine` | Rust hosts | on after 07-M2 rig pass |
| `--ltr` | Rust Mac host | off until 07-M3 rig pass |
| `--intra-refresh` | Windows host | off |
| `ORCHARDPANE_WINUI_FASTINPUT` | WinUI app | off (C ABI input path, only if needed) |
| `--reproject`, `--beam-race`, `--text-layer`, `--super-res` | viewer/hosts (plan 12) | off until each gate passes |
| Settings "Lowest latency (VRR)", "Reduce Wi-Fi stutter" (Mac AWDL) | viewer / Mac app | VRR on in full screen when supported; AWDL opt-in |
| Capabilities JSON `files`, `viewport`, `ltr`, `udpInput`, `cursor`, `slices`, `hevc444`, `motionHints`, `textLayer` | host → viewer | advertised only when the host feature is on |

## Shared verification matrix

Every milestone lists its own checks; these always run before a commit.

| Check | Command | Applies to |
|---|---|---|
| Rust format | `cargo fmt --all -- --check` | every Rust change |
| Rust lint | `cargo clippy --workspace --all-targets -- -D warnings` | every Rust change |
| Rust tests | `cargo test --workspace --exclude orchardpane-tauri` | every Rust change |
| UI | `npm --prefix ui run typecheck`, `npm --prefix ui run lint`, `npm --prefix ui run build` | any `ui/` change |
| IPC | `npm run check:ipc` | any `src-tauri/` or `ui/src/types/ipc.ts` change |
| Swift Mac host (until 09 M7) | `macos-host/build.sh`; `orchardpane-host --encodetest --seconds 2`; `--selftest --seconds 2` | any `macos-host/Sources` change |
| Rust Mac host (from 09 M2) | `cargo build -p orchardpane-host-macos --release`; same `--encodetest`/`--selftest` | any `crates/host*` change |
| Mac app | `xcodegen` + `xcodebuild -scheme OrchardPaneHostApp build` (added in 01-A3) | any `macos-host/App` change |
| WinUI | `dotnet build windows-app/OrchardPane.WinUI.sln -c Release` (added in 03-M5) | any `windows-app/` change |
| Apple core | `swift test --package-path apple-client-core` | any shared Swift change |

Rig (from `architecture.md`): Windows PC (Ryzen 7 9800X3D, RTX 5070), Mac mini
M4 macOS 27.2 at 2560×1440, Honor phone, iPhone, iPad; a throttled 2.4 GHz
profile (`clumsy` on Windows or `tc netem` on a Linux bridge). Targets and how
each is measured: plan 08.

## Media-path rules for every plan

All capture, encode, decode and present work follows
[../../design/gpu-media-path.md](../../design/gpu-media-path.md): frames stay
on the GPU, no GPU copies outside the exception register, hardware codecs at the
lowest public level, the bitstream written once per side, present on arrival,
no allocation per frame, and the `MediaPathStats` counters prove it.

## Compatibility rules for every plan

- OPV1, OPV2, OPA1, OPA2 bytes do not change for existing packet types; the
  Rust Mac host is byte-compatible with the Swift host (09 parity gate).
- New OPV1 packet types (20–28), control command 24, and new OPV2 packet
  types (11–16) are sent **only** after the peer advertised the matching
  capability; the Swift host disconnects on unknown OPV1 types and OPV2 parsing
  rejects unknown types.
- Phase 1 closes only when every plan, including the four plan 12 ideas, has
  shipped or the owner has ruled on a failed gate.
- The Swift host is frozen: bug fixes only, never new wire features.
- The Tauri IPC table changes only where a plan says so, and `npm run check:ipc` passes.
- Tauri keeps building and streaming at every commit; it is the reference viewer.
