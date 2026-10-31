# Oyna — Master Engineering Roadmap & Task Execution Plans

Welcome to the **Oyna** implementation plan repository. This directory contains self-contained, industrial-grade execution plans designed for autonomous coding agents and engineers to fix all current bugs, enforce strict code-quality gates, and evolve Oyna from a Mac-specific VNC viewer into a **best-in-class, cross-platform unified Remote Desktop, VNC, and Ultra-Low-Latency Screen Sharing Host & Client** for Windows, macOS, and Linux.

---

## 1. Root-Cause Audit Summary (Current Bugs Identified)

Before executing feature work, our codebase audit identified the exact root causes of the user-reported bugs and several critical latent defects:

| Bug ID | Reported Symptom | Exact Root Cause in Codebase | Target Task |
| :--- | :--- | :--- | :--- |
| **BUG-01** | **Opens with 2 unconnectable devices (`Mac Mini #1` & `Mac Mini #2`) and hardcoded "Mac Mini" labels everywhere** | [`ui/src/App.tsx`](../../ui/src/App.tsx) (L18–39) initializes `macs` state with two fake dummy objects (`mac-mini-1.local`, `mac-mini-2.local`). Additionally, `activeMac` (`L61`) is not null-safe when `macs` is empty, and UI labels in `App.tsx`, `ConnectModal.tsx`, `MacViewport.tsx`, `tauri.conf.json`, and `oyna_standalone.py` hardcode `"Mac Mini"` regardless of the remote OS. | [`02-device-state-and-ui-dehardcoding`](./02-device-state-and-ui-dehardcoding/IMPLEMENTATION_PLAN.md) |
| **BUG-02** | **"Scan LAN" duplicates devices and discovers the local Windows PC itself, causing an infinite "Mirror Effect" (Hall of Mirrors) when connected** | 1. **Duplication**: In [`crates/bonjour-discovery/src/lib.rs`](../../crates/bonjour-discovery/src/lib.rs) (L33–48 & L56–84), mDNS picks the first address (often IPv6 `fe80::` or secondary NIC) and keys `by_ip` by IP string, then the `/24` IPv4 sweep discovers the same host under its IPv4 address (`192.168.x.y`), inserting a second entry.<br>2. **Self-Discovery & Mirror Loop**: The `/24` scanner probes all `.1..=254` IPs without filtering out the local machine's own IPv4/IPv6 interfaces. When a local VNC server or port-forward is listening on `:5900`, Oyna discovers itself and connects to the local display, creating a recursive frame-capture & input-injection feedback loop. | [`03-lan-discovery-dedup-and-loopback-guard`](./03-lan-discovery-dedup-and-loopback-guard/IMPLEMENTATION_PLAN.md) |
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
    T08["08: OynaStream Ultra-Low-Latency Native Protocol"]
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
7. [**`07-cross-platform-host-server-engine`**](./07-cross-platform-host-server-engine/IMPLEMENTATION_PLAN.md) — Enable Oyna to act as a **Host (Server)** on Windows, macOS, and Linux using DXGI Desktop Duplication / `Windows.Graphics.Capture`, `ScreenCaptureKit`, native OS input injection (`SendInput` / `CGEventPost`), and a built-in RFB 3.8 + mDNS server with granular guest permissions.

### Phase 3: Next-Gen Streaming & Best-in-Class Experience
8. [**`08-ultra-low-latency-native-streaming-protocol`**](./08-ultra-low-latency-native-streaming-protocol/IMPLEMENTATION_PLAN.md) — Implement **OynaStream**, a hybrid QUIC/WebRTC + Hardware H.264/HEVC/AV1 (NVENC/AMF/QSV/VideoToolbox) + Zstd Dirty-Tile protocol for sub-5ms 4K120Hz 4:4:4 streaming and efficient 1-to-many LAN broadcasting between Oyna peers.
9. [**`09-modern-ui-ux-and-productivity-suite`**](./09-modern-ui-ux-and-productivity-suite/IMPLEMENTATION_PLAN.md) — Redesign the UI into a pro-grade command studio with 2×2 Multi-Peer Matrix View, auto-hiding fullscreen HUD, real-time network/frame telemetry overlay, Opus system audio streaming, and drag-and-drop file transfer.

### Phase 4: Post-Execution Audit Fixes & End-to-End Wiring (Completed ✅)
Following the initial execution of Tasks 01–09, Tasks 10–12 resolved client/host regressions and wired persistent peer profiles, ZRLE streaming compression, file transfer, and scroll inertia (51/51 tests passing):
10. [**`10-fix-client-regressions-and-persistence`**](./10-fix-client-regressions-and-persistence/IMPLEMENTATION_PLAN.md) — Load `list_saved_peers` on startup in `App.tsx`, restore the accidentally deleted `Ctrl + \`` device cycling shortcut (with `release_all_keys`), fix premature `ContinuousUpdates` handshake freezing standard VNC servers after Frame 1, forward `WH_KEYBOARD_LL` intercepted `Alt+Tab`/`Win+Space`/`Win` events to the active session, fix Windows/Linux toolbar gesture names (`WinTaskView`/`WinShowDesktop`/`WinLock`), and wire native Tauri `setFullscreen`.
11. [**`11-fix-host-server-zrle-and-capture-lifecycle`**](./11-fix-host-server-zrle-and-capture-lifecycle/IMPLEMENTATION_PLAN.md) — Fix `WindowsGdiCapturer` `spawn_blocking` thread leak on `stop_hosting` using an `AtomicBool` stop flag, fix Red/Blue channel inversion between Host and Client (`SetPixelFormat` + BGR CPIXEL ordering), use persistent `flate2::Compress` (`FlushCompress::Sync`) for ZRLE in `server.rs`, wire `kick_guest` & `set_guest_permission` to active guest sockets, and fix `MOUSEEVENTF_MIDDLEUP` typo in `InputInjector::release_all`.
12. [**`12-wire-oyna-stream-file-transfer-and-scroll`**](./12-wire-oyna-stream-file-transfer-and-scroll/IMPLEMENTATION_PLAN.md) — Feed live session decode time, byte count, and FPS into `StreamEngine` so `TelemetryOverlay` shows real metrics instead of static defaults, replace the simulated `setInterval` in `FileDropOverlay` with real chunked file transfer to `Downloads/Oyna/`, and wire the 120Hz (`8ms`) smooth-scroll inertia decay ticker.

### Phase 5: Protocol Edge-Case Hardening, Native OynaStream Network Transport & 60FPS Audio/Video Engine (Completed ✅)
Following our Round 3 audit, Tasks 13–15 resolved late-joiner blank screens, OS-aware modifier passthrough, native `Encoding::OynaXorZstd (-320)` wire streaming, live RTT Ping/Pong (`msg_type 252`), 60FPS screen capture, and WebAudio packet framing (55/55 tests passing):
13. [**`13-fix-host-late-joiner-clipboard-cursor-and-os-keymap`**](./13-fix-host-late-joiner-clipboard-cursor-and-os-keymap/IMPLEMENTATION_PLAN.md) — Fix the **Late-Joiner Blank Screen Bug** on stationary hosts (handling `FramebufferUpdateRequest(incremental=0)` and forcing an initial full-screen frame for every new guest), fix `default_view_only` being ignored (`view_only: false` hardcoded in `server.rs`) and `connected_at_secs` evaluating to `0`, auto-sync `swap_ctrl_and_cmd` with `activePeer.osKind` so pressing `Ctrl+C` on a Windows/Linux peer sends `Ctrl+C` instead of `Win+C`, prevent the `send_wheel_event` Tokio task stampede using an `AtomicBool` single-ticker guard, and wire host `ClientCutText` clipboard & `CursorPos (-232)` sync.
14. [**`14-oyna-stream-native-network-transport-and-lan-broadcast`**](./14-oyna-stream-native-network-transport-and-lan-broadcast/IMPLEMENTATION_PLAN.md) — Upgrade Oyna-to-Oyna sessions from legacy RFB ZRLE to native **OynaStream SIMD XOR + Zstd/LZ4 (`Encoding::OynaXorZstd = -320`)**, wire live RTT Ping/Pong & remote quality mode switching (`msg_type 252`) so changing the UI quality preset dynamically reconfigures the remote host encoder, and wire `MulticastBroadcaster` (`239.255.77.88:5991`) with XOR FEC when `LanBroadcast` mode is selected.
15. [**`15-dxgi-gpu-capture-cross-platform-backends-and-audio`**](./15-dxgi-gpu-capture-cross-platform-backends-and-audio/IMPLEMENTATION_PLAN.md) — Upgrade host screen capture from 30 FPS (`33ms`) to **60 FPS (`16ms`)** with a cross-platform `ScreenCapturer` trait, composite the host cursor so view-only guests can follow the presenter's pointer, and add real-time low-latency desktop audio streaming (`msg_type 253`) with WebAudio playback and a Mute/Unmute HUD toggle.

### Phase 6: Keyframe Recovery, Live Remote Multi-Monitor Switching & Pro Studio Recording (Completed ✅)
Following our Round 4 audit, Tasks 16–18 resolved `OynaXorZstd (-320)` keyframe recovery (`is_keyframe = send_full`), wired `disconnect_mac` and Host-to-Guest `ServerCutText (msg_type 3)` clipboard sync, added remote display switching (`OynaWireControl::DisplayList` / `SwitchDisplay`) + `DesktopSize (-223)` dynamic canvas resizing, wired `MulticastReceiver`, replaced the baked-in cursor bitmap with a zero-overhead `CursorPos (-232)` SVG Remote Presenter Cursor Overlay, and added one-click PNG Snapshots & 60FPS WebM Session Recording (58/58 tests passing):
16. [**`16-fix-oyna-xor-keyframe-disconnect-and-host-clipboard`**](./16-fix-oyna-xor-keyframe-disconnect-and-host-clipboard/IMPLEMENTATION_PLAN.md) — Fix `encode_oyna_xor_rect` to emit non-XOR keyframes (`flags = 0x00`) when `send_full` (`incremental = 0`) is requested after Frame 1 so `prev_client_rgba` never desynchronizes from `decoder.canvas_rgba`, wire the `"Disconnect"` button (`disconnect_mac`) in the Sidebar & Command Palette, and complete **Host-to-Guest clipboard synchronization** (`ServerCutText`, `msg_type 3`).
17. [**`17-wire-multicast-receiver-remote-display-switching-and-audio`**](./17-wire-multicast-receiver-remote-display-switching-and-audio/IMPLEMENTATION_PLAN.md) — Add live **Remote Multi-Monitor Discovery & Switching** (`OynaWireControl::DisplayList` + `SwitchDisplay`) so viewers can switch between Display 1, Display 2, etc. from the Viewer toolbar with automatic `DesktopSize (-223)` canvas resizing, wire server-side `AudioPacket (msg_type 253)` broadcasting + gapless `nextAudioTimeRef` WebAudio scheduling, and wire `MulticastReceiver` on the client for `LanBroadcast` mode.
18. [**`18-viewer-screenshot-session-recording-and-remote-cursor-overlay`**](./18-viewer-screenshot-session-recording-and-remote-cursor-overlay/IMPLEMENTATION_PLAN.md) — Replace the baked-in 36px bitmap cursor in `WindowsGdiCapturer` (which causes double cursors and extra dirty tiles on mouse move) with a zero-overhead `CursorPos (-232)` SVG Remote Cursor Overlay in `MacViewport.tsx`, and add one-click **Lossless PNG Snapshot (`📷`)** and **60FPS WebM Video Recording (`⏺ Record`)** to the Viewer toolbar, Floating HUD, and Command Palette.

### Phase 7: Handshake Race Hardening, WebGPU Snapshot Readback & QoS Polish (Completed ✅)
Our Round 5 audit of the executed Tasks 16–18 codebase identified 4 remaining timing/lifecycle edge cases, resolved across Tasks 19–20 (59/59 tests passing):
19. [**`19-fix-display-list-handshake-race-and-host-panel-switcher`**](./19-fix-display-list-handshake-race-and-host-panel-switcher/IMPLEMENTATION_PLAN.md) — Fix the race condition in `server.rs` where `OynaWireControl::DisplayList` is broadcast on `ClientConnected` before the guest finishes RFB auth and `SetEncodings (-320)` negotiation (causing `write_task` to drop the initial monitor list), enforce `!is_view_only` on `OynaWireControl::SwitchDisplay`, update `ActiveHostSession.display` dynamically on monitor switch, and add a live monitor switcher `<select>` inside `HostControlPanel.tsx` while hosting is active.
20. [**`20-fix-webgpu-snapshot-peer-remove-leak-and-qos-loop`**](./20-fix-webgpu-snapshot-peer-remove-leak-and-qos-loop/IMPLEMENTATION_PLAN.md) — Synchronously invoke `renderWebGpu` right before `canvas.toDataURL("image/png")` in `MacViewport.tsx` so snapshots on stationary WebGPU canvases never read an empty swapchain texture, disconnect any active `MacSessionHandle` inside `remove_saved_peer` so removing a `LIVE` peer card never leaks background TCP/Tokio tasks, and feed live `Pong` RTT into `StreamEngine::handle_qos_feedback`.

### Phase 8: Open-Host Modal Fix, Multi-Peer Telemetry Isolation & Standalone Python Parity (Completed ✅)
Our Round 6 audit of the executed Tasks 19–20 codebase identified 3 final improvements across the React modal, multi-peer `StreamEngine` state, and the standalone Python script, all resolved and verified across Tasks 21–22 (59/59 Rust tests passing, 0 Clippy/ESLint/TS warnings, Python standalone syntax & ZRLE/loopback verified):
21. [**`21-fix-connect-modal-no-auth-and-per-peer-stream-telemetry`**](./21-fix-connect-modal-no-auth-and-per-peer-stream-telemetry/IMPLEMENTATION_PLAN.md) — Remove the blocking `required` attribute on the password field in `ConnectModal.tsx` so users can connect to `"No Auth (Open)"` (`HostAuthMode::None`) hosts with an empty password, and isolate `StreamEngine` per `MacSessionHandle` so `1x2` and `2x2` Multi-Peer Matrix Viewports report independent FPS, bandwidth, and RTT telemetry.
22. [**`22-upgrade-standalone-python-zrle-loopback-and-cross-platform-ui`**](./22-upgrade-standalone-python-zrle-loopback-and-cross-platform-ui/IMPLEMENTATION_PLAN.md) — Upgrade `oyna_standalone.py` with a multi-NIC self-connection loopback guard (preventing the Mirror Effect bug), full RFC 6143 ZRLE palette subencodings (`2..=16`, `130..=255`) + `CopyRect (1)` handling, and a `"Disconnect"` button + `Ctrl <-> ⌘` toggle + Windows/Linux gesture support.

### Phase 9: Frame Fan-Out, Real-Time Audio Delivery & Auto-Reconnect (Completed ✅)
Following live end-to-end testing of the executed Tasks 10–22 codebase against a real macOS Screen Sharing host (Windows → Mac mini over LAN), Task 23 closed three viewer-side gaps (67/67 Rust tests passing, 0 Clippy/ESLint/TS warnings, live-verified over WebView2 CDP):
23. [**`23-viewer-fanout-realtime-audio-and-auto-reconnect`**](./23-viewer-fanout-realtime-audio-and-auto-reconnect/IMPLEMENTATION_PLAN.md) — Replace the last-writer-wins `Option<Channel>` frame channel with a keyed `HashMap` fan-out (`stream_frames` takes a per-attach `channel_id`, new `detach_frame_stream` command, `broadcast_frame` helper shared by the reader and multicast receiver), carry audio PCM as base64 instead of a JSON byte array (~5x → ~1.33x IPC overhead) with correct multi-channel WebAudio playback, and add RustDesk-style auto-reconnect with exponential backoff (1s→10s, 6 attempts) using the stored keyring credential, cancelled by any manual disconnect/connect.

### Phase 10: Apple Codec Fast Path & Honest Wire Telemetry (Completed ✅)

Live Windows → macOS testing of the Task 23 codebase showed a laggy stream that the UI
reported as broadband-busting throughput. Task 24 fixed both the encoder negotiation and
the metric that made the stream look expensive (72/72 Rust tests passing, 0
Clippy/ESLint/TS warnings, live-verified over WebView2 CDP):

24. [**`24-apple-fast-path-codec-and-wire-telemetry`**](./24-apple-fast-path-codec-and-wire-telemetry/IMPLEMENTATION_PLAN.md) — Negotiate Apple's `0x3ea` "High Quality" still-image codec (`Encoding::AppleRgb565`) instead of ZRLE for macOS hosts (ZRLE omitted so `screensharingd` cannot pick its slowest encoder), implement the decoder for its real on-wire layout (big-endian byte pair, three 5-bit channels in bits 14..0, bit 15 unused — fitted against lossless ZRLE frames to 3.6/255 mean error), add a `CountingReader` wire-byte counter so telemetry distinguishes true socket bandwidth (`network_kbps`, "Network (Wire)") from decoded pixel throughput, and decay idle telemetry to zero via `StreamEngine::tick()`. Result: 37–44 FPS at 6.2–7.5 Mbps versus ~33 Mbps on the old ZRLE path.

### Phase 11: Live Codec Renegotiation & Codec-Accurate Telemetry (Completed ✅)

Task 25 closed the Task 24 follow-ups (78/78 Rust tests passing, 0 Clippy/ESLint/TS
warnings, live-verified over WebView2 CDP):

25. [**`25-apple-codec-renegotiation-and-telemetry-accuracy`**](./25-apple-codec-renegotiation-and-telemetry-accuracy/IMPLEMENTATION_PLAN.md) — Report the **negotiated** wire encoding (`FrameDecoder::last_frame_encoding` → `StreamingMetrics.active_encoding`) and the real transport in the overlay instead of the preset's media codec; renegotiate Apple encodings on quality-preset changes (`UltraText` → bit-exact 32-bit zlib, other tiers → `0x3ea`) with an RFC 1950 header check that resets the shared inflate stream only when `screensharingd` actually restarts it; and record that `0x09` push streaming is **not** honoured on the unencrypted standard-RFB path (arming it starved the stream to watchdog-pulled full repaints), keeping the wire primitive documented but disabled.

### Phase 12: Codebase Quality Overhaul (Planned)

Task 26 turns the October 2026 cross-language audit (Rust, TypeScript, Swift, Kotlin,
C++/ObjC++, scripts, CI) into parallel workstreams. Each workstream has its own
worktree, branch and exclusive set of files:

26. [**`26-quality-overhaul`**](./26-quality-overhaul/README.md) — Wave 1 (10 parallel
    workstreams): RFB and tile-codec input bounds, a PAKE for PIN pairing, never
    crashing without NVENC, capture-loop pacing and leak fixes, bounded Tauri channels,
    native-video race and use-after-free fixes, UI per-frame and IPC-contract fixes,
    Swift and Kotlin concurrency fixes, and CI hardening. Wave 2: Rust lint ratchet and
    edition 2024, one protocol implementation per language checked against shared
    conformance vectors, and end-to-end latency tracing. Wave 3: split oversized files
    and apply formatters.






