# OrchardPane — Master Engineering Roadmap & Task Execution Plans

Welcome to the **OrchardPane** implementation plan repository. This directory contains self-contained, industrial-grade execution plans designed for autonomous coding agents and engineers to fix all current bugs, enforce strict code-quality gates, and evolve OrchardPane from a Mac-specific VNC viewer into a **best-in-class, cross-platform unified Remote Desktop, VNC, and Ultra-Low-Latency Screen Sharing Host & Client** for Windows, macOS, and Linux.

---

## 1. Root-Cause Audit Summary (Current Bugs Identified)

Before executing feature work, our codebase audit identified the exact root causes of the user-reported bugs and several critical latent defects:

| Bug ID | Reported Symptom | Exact Root Cause in Codebase | Target Task |
| :--- | :--- | :--- | :--- |
| **BUG-01** | **Opens with 2 unconnectable devices (`Mac Mini #1` & `Mac Mini #2`) and hardcoded "Mac Mini" labels everywhere** | [`ui/src/App.tsx`](../../ui/src/App.tsx) (L18–39) initializes `macs` state with two fake dummy objects (`mac-mini-1.local`, `mac-mini-2.local`). Additionally, `activeMac` (`L61`) is not null-safe when `macs` is empty, and UI labels in `App.tsx`, `ConnectModal.tsx`, `MacViewport.tsx`, `tauri.conf.json`, and `orchardpane_standalone.py` hardcode `"Mac Mini"` regardless of the remote OS. | [`02-device-state-and-ui-dehardcoding`](./02-device-state-and-ui-dehardcoding/IMPLEMENTATION_PLAN.md) |
| **BUG-02** | **"Scan LAN" duplicates devices and discovers the local Windows PC itself, causing an infinite "Mirror Effect" (Hall of Mirrors) when connected** | 1. **Duplication**: In [`crates/bonjour-discovery/src/lib.rs`](../../crates/bonjour-discovery/src/lib.rs) (L33–48 & L56–84), mDNS picks the first address (often IPv6 `fe80::` or secondary NIC) and keys `by_ip` by IP string, then the `/24` IPv4 sweep discovers the same host under its IPv4 address (`192.168.x.y`), inserting a second entry.<br>2. **Self-Discovery & Mirror Loop**: The `/24` scanner probes all `.1..=254` IPs without filtering out the local machine's own IPv4/IPv6 interfaces. When a local VNC server or port-forward is listening on `:5900`, OrchardPane discovers itself and connects to the local display, creating a recursive frame-capture & input-injection feedback loop. | [`03-lan-discovery-dedup-and-loopback-guard`](./03-lan-discovery-dedup-and-loopback-guard/IMPLEMENTATION_PLAN.md) |
| **BUG-03** | **Shortcuts & gestures (`Mac ⌘ Swap`, `Spotlight`, `Mission Control`, `Alt+Tab`, `Win+Space`, `Ctrl+\``) fail or leave modifier keys stuck** | 1. **Canvas Focus Theft**: [`MacViewport.tsx`](../../ui/src/components/MacViewport.tsx) (L134–173) binds `onKeyDown`/`onKeyUp` only to `<canvas>` and only focuses `<canvas>` on `onMouseDown`. Clicking any `<header>` button (`Spotlight`, `Mac ⌘ Swap`, etc.) steals focus from `<canvas>`, so subsequent typing is ignored.<br>2. **Zero-Delay Synthetic Chords**: [`main.rs`](../../src-tauri/src/main.rs) (L133–153) bursts all 4 `KeyEvent` packets of a gesture in `<10µs` with no hold delay; macOS `screensharingd` drops modifier flags on zero-duration chords.<br>3. **OS Shortcut Hijacking**: Windows intercepts `Win+Space`, `Alt+Tab`, `Alt+Space`, and `Win` before WebView2 sees them because the planned `WH_KEYBOARD_LL` hook in `mac-input-bridge` was never implemented.<br>4. **Stuck Modifiers**: Switching devices via `Ctrl + \`` or losing window focus happens after `ControlLeft` (`⌘`) key-down was sent to the previous peer, never sending key-up.<br>5. **Broken Scroll Inertia**: `send_wheel_event` (`main.rs` L103–131) only steps inertia once per wheel event instead of running a 120Hz loop, leaving stale velocity in `MacInputBridge`. | [`04-input-bridge-shortcuts-and-gestures`](./04-input-bridge-shortcuts-and-gestures/IMPLEMENTATION_PLAN.md) |
| **BUG-04** | **ZRLE/Zlib stream corruption on large rects, ignored resolution resizes, missing hardware cursor, and zombie sessions on reconnect** | 1. [`decoder.rs`](../../crates/rfb-protocol/src/decoder.rs) (L92, L113) calls `flate2::Decompress::decompress` only once into a fixed buffer instead of looping until input is consumed, corrupting the persistent zlib stream on large/high-entropy updates.<br>2. [`session.rs`](../../src-tauri/src/session.rs) (L112) ignores `DecodedUpdate::Resized` and `CursorMoved`, and `MacViewport.tsx` ignores `"mac-cursor-update"`.<br>3. `connect_mac` (`main.rs` L38) overwrites existing `mac_id` sessions without sending `SessionCommand::Disconnect`, leaking background tasks. | [`05-rfb-protocol-resilience-and-lifecycle`](./05-rfb-protocol-resilience-and-lifecycle/IMPLEMENTATION_PLAN.md) |
| **BUG-05** | **High CPU usage & frame rate bottleneck on 1080p/4K streams** | [`decoder.rs`](../../crates/rfb-protocol/src/decoder.rs) Base64-encodes every dirty rect into JSON over Tauri events, and [`MacViewport.tsx`](../../ui/src/components/MacViewport.tsx) (L53–58) runs `atob()` + a byte-by-byte JS `charCodeAt` loop on the UI thread, while `retina_lanczos.wgsl` is an unused stub. | [`06-zero-copy-ipc-and-webgpu-renderer`](./06-zero-copy-ipc-and-webgpu-renderer/IMPLEMENTATION_PLAN.md) |

---

## 2. Task Directory & Execution Order

Each task folder below contains a complete, step-by-step `IMPLEMENTATION_PLAN.md` specifying exact file paths, data structures, algorithms, lint rules, and verification commands.

```mermaid
flowchart TD
    T01["01: Engineering Standards, Lints & Architecture"]
    T02["02: Device State, Persistence & UI Dehardcoding"]
    T03["03: LAN Discovery Deduplication & Loopback Guard"]
    T04["04: Input Bridge, OS Hooks, Shortcuts & Gestures"]
    T05["05: RFB Protocol Resilience, Cursor & Session Lifecycle"]
    T06["06: Zero-Copy Binary IPC & WebGPU Lanczos3 Renderer"]
    T07["07: Cross-Platform Screen Sharing Host Engine"]
    T08["08: OrchardStream Ultra-Low-Latency Native Protocol"]
    T09["09: Modern Multi-Peer UI/UX, Audio & File Transfer"]

    T01 --> T02
    T01 --> T03
    T01 --> T04
    T01 --> T05
    T02 --> T06
    T05 --> T06
    T05 --> T07
    T06 --> T08
    T07 --> T08
    T06 --> T09
    T07 --> T09
```

### Phase 1: Foundation & Critical Bug Fixes (Immediate Priority)
1. [**`01-engineering-standards-and-lints`**](./01-engineering-standards-and-lints/IMPLEMENTATION_PLAN.md) — Workspace-wide Clippy/Rustfmt/ESLint/TypeScript strict configuration, architectural rules, error handling, structured logging (`tracing`), and CI quality gates.
2. [**`02-device-state-and-ui-dehardcoding`**](./02-device-state-and-ui-dehardcoding/IMPLEMENTATION_PLAN.md) — Remove hardcoded `Mac Mini #1 / #2` dummy nodes, make empty peer state safe, replace Mac-only terminology with a unified cross-platform `PeerDevice` model, and add persistent storage + OS credential keychain support.
3. [**`03-lan-discovery-dedup-and-loopback-guard`**](./03-lan-discovery-dedup-and-loopback-guard/IMPLEMENTATION_PLAN.md) — Fix LAN scan duplicate entries across mDNS/IPv4/IPv6, filter out all local machine IPs during discovery, and enforce a self-connection loopback guard to prevent the infinite "Hall of Mirrors" display/input recursion bug.
4. [**`04-input-bridge-shortcuts-and-gestures`**](./04-input-bridge-shortcuts-and-gestures/IMPLEMENTATION_PLAN.md) — Fix `<canvas>` focus theft, add timed chord synthesis + QEMU Extended Key Events (`-258`), implement the Windows `WH_KEYBOARD_LL` low-level keyboard hook for `Win+Space`/`Alt+Tab`, add modifier state tracking with blur/switch auto-release, and wire the 120Hz smooth-scroll ticker.
5. [**`05-rfb-protocol-resilience-and-lifecycle`**](./05-rfb-protocol-resilience-and-lifecycle/IMPLEMENTATION_PLAN.md) — Fix Zlib/ZRLE multi-chunk decompression, implement `ContinuousUpdates (-313)` and Tight/JPEG decoding, wire `RichCursor`, `CursorPos`, and `DesktopSize`/`ExtendedDesktopSize` events to the UI, and fix session disconnect/reconnect cleanup and bidirectional clipboard sync.

### Phase 2: High-Performance Rendering & Host Mode (Core Platform Expansion)
6. [**`06-zero-copy-ipc-and-webgpu-renderer`**](./06-zero-copy-ipc-and-webgpu-renderer/IMPLEMENTATION_PLAN.md) — Replace Base64 JSON frame events with raw binary Tauri v2 `Channel` streaming and a WebGPU (`navigator.gpu`) texture renderer featuring a true 6×6 Lanczos3 + Contrast Adaptive Sharpening (CAS) WGSL shader.
7. [**`07-cross-platform-host-server-engine`**](./07-cross-platform-host-server-engine/IMPLEMENTATION_PLAN.md) — Enable OrchardPane to act as a **Host (Server)** on Windows, macOS, and Linux using DXGI Desktop Duplication / `Windows.Graphics.Capture`, `ScreenCaptureKit`, native OS input injection (`SendInput` / `CGEventPost`), and a built-in RFB 3.8 + mDNS server with granular guest permissions.

### Phase 3: Next-Gen Streaming & Best-in-Class Experience
8. [**`08-ultra-low-latency-native-streaming-protocol`**](./08-ultra-low-latency-native-streaming-protocol/IMPLEMENTATION_PLAN.md) — Implement **OrchardStream**, a hybrid QUIC/WebRTC + Hardware H.264/HEVC/AV1 (NVENC/AMF/QSV/VideoToolbox) + Zstd Dirty-Tile protocol for sub-5ms 4K120Hz 4:4:4 streaming and efficient 1-to-many LAN broadcasting between OrchardPane peers.
9. [**`09-modern-ui-ux-and-productivity-suite`**](./09-modern-ui-ux-and-productivity-suite/IMPLEMENTATION_PLAN.md) — Redesign the UI into a pro-grade command studio with 2×2 Multi-Peer Matrix View, auto-hiding fullscreen HUD, real-time network/frame telemetry overlay, Opus system audio streaming, and drag-and-drop file transfer.
