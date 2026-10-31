# Phase 1 plans: overview

Design and decisions: [../../design/phase-1-mac-mini-from-windows.md](../../design/phase-1-mac-mini-from-windows.md).
Every plan follows `AGENTS.md`. No plan starts until the design checklist is approved.

## Plans

| # | Plan | Owner area | Gate |
|---|---|---|---|
| 01 | [macOS menu-bar host](01-macos-menu-bar-host.md) | `macos-host/` | none |
| 02 | [Login-window helper and headless setup](02-login-window-helper-and-headless-setup.md) | `macos-host/` | spike S2 |
| 03 | [WinUI 3 shell and native session windows](03-winui3-shell-and-native-windows.md) | `crates/protocol`, `crates/viewer`, `crates/viewer-ffi`, `windows-app/` | spike S3 |
| 04 | [D3D11 video renderer and native audio](04-d3d11-video-renderer.md) | `crates/win-presenter`, `crates/viewer` | none |
| 05 | [Virtual display](05-virtual-display.md) | `macos-host/`, `crates/protocol` | spike S1 |
| 06 | [Input, clipboard and file drop](06-input-clipboard-and-file-drop.md) | `crates/protocol`, `crates/viewer`, `macos-host/`, `windows-app/` | none |
| 07 | [Sharp text and intra-refresh](07-sharp-text-and-intra-refresh.md) | `macos-host/`, `crates/windows-host`, `crates/viewer` | spike S4 |
| 08 | [Verification and rollout](08-verification-and-rollout.md) | `docs/verification/`, `scripts/` | n/a |

## Spikes (time-boxed, throwaway code, results recorded before the gated work)

Spike code lives on a `spike/*` branch and is never merged. Each writes a short
record in `docs/verification/phase-1-spike-<name>.md`.

| Spike | Question | Time box | Blocks |
|---|---|---|---|
| S1 | Does `CGVirtualDisplay` create, resize and destroy a display that ScreenCaptureKit captures on macOS 27 / M4? At the login window? | 2 days | 05 M1+ |
| S2 | Does a LoginWindow-session LaunchAgent running the app binary capture and inject with the user's TCC grants? | 2 days | 02 M2+ |
| S3 | Does `uniffi-bindgen-cs` generate working C# for UniFFI 0.32 objects, callbacks and async? Does it survive Native AOT? | 1 day | 03 M4+ |
| S4 | On the M4: keyframe ratio with `AllowTemporalCompression=false` vs `true`; does `EnableLTR` work for H.264 and HEVC with the low-latency encoder? | 1 day | 07 M1+ |

## Dependency graph

```
01-M1 kit split ─► 01-M2 prompter ─► 01-M3 app ─► 01-M4 login item ─► 01-M5..M7
                                        │
                                        ├─► 02 (after S2) ─► 02-M1..M5
                                        └─► 05 (after S1) ─► 05-M1 ─► 05-M2 (needs 03-M1) ─► 05-M3 (needs 03-M7)
03-M1 crates/protocol ─► 03-M2/M3 crates/viewer ─► 03-M4 viewer-ffi (after S3) ─► 03-M5 WinUI shell
                                │                                                  │
04-M1 win-presenter ─► 04-M2 composition swap chain ─► 04-M3 Rust→presenter ──────►03-M7 session window
                                └─► 04-M4 WASAPI audio ───────────────────────────►
03-M1 ─► 06-M3 file protocol ─► 06-M4 Mac receiver (needs 01-M1) ─► 06-M5 Explorer drop (needs 03-M7)
03-M7 ─► 06-M1 Ctrl/Cmd + hook, 06-M2 clipboard
S4 ─► 07-M1 encoder fix ─► 07-M2 refinement ─► 07-M3 LTR (needs 03-M1) ─► 07-M4 NVENC ─► 07-M5 ABR/idle
07-M0 harness ─► everything measured in 08
```

## Recommended sequence

Two tracks run in parallel; one person can interleave them.

| Week | Mac track | Windows track |
|---|---|---|
| 1 | 01-M1, 01-M2, 01-M3; S2, S4 | 03-M1; S3 |
| 2 | 01-M4, 01-M5; 07-M0, 07-M1 | 03-M2, 03-M3 (Tauri on `crates/viewer`) |
| 3 | 01-M6, 01-M7; S1 | 04-M1, 04-M2, 03-M4 |
| 4 | 02-M1..M3 (if S2 passed) | 03-M5, 03-M6, 04-M3, 04-M4 |
| 5 | 05-M1..M2 (if S1 passed) | 03-M7, 06-M1, 06-M2 |
| 6 | 06-M4, 07-M2 | 06-M3, 06-M5, 05-M3 |
| 7 | 07-M3, 02-M4/M5, 05-M4 | 07-M4, 03-M8 |
| 8 | 08: rig matrix, phase report, daily use | |

Why this order:

1. **01 first.** The Tauri viewer already streams from the CLI host. A host that
   starts with the Mac and asks in a window instead of a terminal is the first
   thing usable every day, and it needs no protocol change.
2. **07-M0/M1 early.** If the Mac encoder really sends only key frames, every
   later measurement (idle traffic, Wi-Fi freezes) is wrong until it is fixed.
3. **03-M1..M3 before any C#.** The WinUI app cannot exist until the session
   engine leaves Tauri. Doing it behind the Tauri viewer, with no behaviour
   change, keeps a working reference viewer.
4. **Gated work after its spike.** 02, 05 and the LTR half of 07 depend on
   behaviour no document guarantees.

## First three commits

1. **`macos-host: split OrchardHostKit library from the CLI`** (01-M1). Move
   every file except `main.swift` into `Sources/OrchardHostKit`, make the types
   the CLI uses `public`, and leave `main.swift` as the CLI. No behaviour
   change. Check: `macos-host/build.sh`, then CI's `--help`, `--encodetest`,
   `--selftest`; on the rig, the Tauri viewer streams from the CLI host as before.
2. **`crates/protocol: shared OPV1 framing and constants`** (03-M1). New
   Tauri-free crate with packet types, header encode/decode, hello/ack/control/
   clipboard/capabilities codecs and golden byte vectors taken from the current
   Rust and Swift encoders. `crates/windows-host/src/protocol.rs` re-exports it.
   Wire bytes are unchanged. Check: `cargo test --workspace --exclude orchardpane-tauri`,
   `cargo clippy --workspace --all-targets -- -D warnings`, `npm run check:ipc`.
3. **`macos-host: route prompts through a HostPrompter protocol`** (01-M2).
   Replace `readLine` pairing and `osascript` consent with a protocol. The CLI
   implementation keeps today's behaviour exactly. Check: `--pair-device`,
   `--pair-typed`, `--accept-one-off` and `--require-consent` behave as in the
   Phase 0 verification record.

## Feature flags

| Flag | Where | Default in Phase 1 |
|---|---|---|
| `--virtual-display` / app setting "Match viewer window" | Mac host | off until S1 + 05 rig pass |
| `--login-window` | Mac app binary (set by LaunchAgent only) | n/a |
| `--refine` / `--no-refine` | Mac host | on after 07-M2 rig pass |
| `--ltr` | Mac host | off until 07-M3 rig pass |
| `--intra-refresh` | Windows host | off |
| `ORCHARDPANE_WINUI_FASTINPUT` | WinUI app | off (C ABI input path, only if needed) |
| Capabilities JSON `files`, `viewport`, `ltr` | host → viewer | advertised only when the host feature is on |

## Shared verification matrix

Every milestone lists its own checks; these always run before a commit.

| Check | Command | Applies to |
|---|---|---|
| Rust format | `cargo fmt --all -- --check` | every Rust change |
| Rust lint | `cargo clippy --workspace --all-targets -- -D warnings` | every Rust change |
| Rust tests | `cargo test --workspace --exclude orchardpane-tauri` | every Rust change |
| UI | `npm --prefix ui run typecheck`, `npm --prefix ui run lint`, `npm --prefix ui run build` | any `ui/` change |
| IPC | `npm run check:ipc` | any `src-tauri/` or `ui/src/types/ipc.ts` change |
| Mac host | `macos-host/build.sh`; `orchardpane-host --encodetest --seconds 2`; `--selftest --seconds 2` | any `macos-host/` change |
| Mac app | `xcodegen` + `xcodebuild -scheme OrchardPaneHostApp build` (added in 01-M3) | any `macos-host/App` change |
| WinUI | `dotnet build windows-app/OrchardPane.WinUI.sln -c Release` (added in 03-M5) | any `windows-app/` change |
| Apple core | `swift test --package-path apple-client-core` | any shared Swift change |

Rig (from `architecture.md`): Windows PC (Ryzen 7 9800X3D, RTX 5070), Mac mini
M4 macOS 27.2 at 2560×1440, Honor phone, iPhone, iPad; a throttled 2.4 GHz
profile (`clumsy` on Windows or `tc netem` on a Linux bridge). Targets and how
each is measured: plan 08.

## Compatibility rules for every plan

- OPV1, OPV2, OPA1, OPA2 bytes do not change for existing packet types.
- New packet types (20–26) are sent **only** after the peer advertised the
  matching capability; the Swift host disconnects on unknown types.
- The Tauri IPC table changes only where a plan says so, and `npm run check:ipc` passes.
- Tauri keeps building and streaming at every commit; it is the reference viewer.
