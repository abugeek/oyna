# OrchardPane 🍎🪟📱
### Unified Remote Desktop, Screen Sharing & Low-Latency Game Streaming Studio

**OrchardPane** is an ultra-low-latency, cross-platform remote desktop and screen sharing studio built in Rust, Tauri v2, React 19, and native platform engines. Designed to aggregate all your devices (Windows PCs, Apple Macs, Android devices) onto a single screen, OrchardPane delivers sub-15ms glass-to-glass latency for gaming, razor-sharp text for coding, and zero-friction 6-digit PIN pairing.

---

## ⚡ Key Capabilities

### 1. Unified Hardware-Accelerated Streaming Core
- **Windows Host**: Direct in-process DXGI Desktop Duplication with Nvidia NVENC (H.264/AV1). Automatically falls back to **Windows Media Foundation (WMF) H.264 MFT** (`CLSID_MSH264EncoderMFT`) on AMD Radeon, Intel Arc / Iris / UHD, Qualcomm Snapdragon, or virtual machines.
- **macOS Host**: Native ScreenCaptureKit capture with VideoToolbox hardware HEVC/H.264 encoding and panel-refresh synchronization (up to 144 Hz).
- **Desktop Client**: Tauri v2 + React 19 utilizing the browser's hardware-accelerated **WebCodecs** API (`VideoDecoder` & `AudioDecoder`) with jitter smoothing.
- **Android Client**: Native Kotlin client with `MediaCodec` hardware decoding and touchscreen/gamepad input.

### 2. Pinned Pairing & LAN Auto-Discovery
- **mDNS Auto-Discovery**: Hosts automatically advertise `_orchardpane._tcp` over Bonjour/mDNS, populating nearby devices into an interactive dashboard on startup.
- **Pairing code**: A host shows a long code (its certificate pin plus a secret token). Viewers pin the certificate and authenticate inside an encrypted **TLS 1.3** tunnel. The old 6-digit PIN mode was removed because it was not secure; the replacement (compare a 6-digit code and emblem on both screens) is being built in `crates/core`, see `docs/design/phase-0-core-and-trust.md`.

### 3. Dual Optimization Presets: Desk Mode vs. Game Mode
- **💼 Desk Mode (60 fps)**: High-quality constant-quality encoding (high CQ target) tuned for razor-sharp text in IDEs, code editors, and spreadsheets without chroma subsampling artifacts.
- **🎮 Game Mode (120/144 fps)**: Low-latency CBR rate control with a single-frame VBV buffer and immediate packet pacing to minimize glass-to-glass latency down to sub-15ms.
- **Pointer Lock Camera Look**: Automatically engages HTML5 Pointer Lock API sending protocol `action: 4` signed relative mouse deltas (`dx`/`dy`) for true 3D/FPS game camera control.
- **Browser Key Traps**: Suppresses browser defaults on `Tab`, `Alt`, `ContextMenu`, and window keys while pointer-locked.

### 4. HTML5 Gamepad / Controller Streaming
- Forwards Xbox, DualShock / DualSense, Switch, and generic Bluetooth/USB controllers directly to the remote host.
- Reads analog stick axes (`-32768..32767`), analog triggers (`0..255`), and 16 digital button masks into a compact 13-byte binary datagram.
- Automatically displays a live `🎮 Controller` indicator badge in the player overlay.

### 5. High-Fidelity Audio Loopback Playout
- Captures host system audio with **WASAPI loopback** (Windows) or **CoreAudio loopback** (macOS).
- Compresses audio via low-latency **Opus** at 48 kHz stereo.
- Decoded and scheduled in the client via the Web Audio API (`AudioContext`) with drift compensation and mute controls.

### 6. Multi-Screen Aggregator & Picture-in-Picture (PiP)
- **Grid Layouts**: Switch effortlessly between `1x1`, `1x2`, and `2x2` grid slots to monitor multiple machines simultaneously.
- **Picture-in-Picture (`PiP`)**: Pin a secondary connected Mac or PC into a floating 360×225px corner viewport with one-click `[ ⇄ Swap ]` and `[ ⛶ Full ]` controls.
- **Fast Hotkeys**:
  - `Ctrl+1` / `Ctrl+2` / `Ctrl+3` / `Ctrl+4`: Instant focus switch between connected devices.
  - `Alt+1` (`1x1`), `Alt+2` (`1x2`), `Alt+3` (`2x2`), `Alt+4` / `Alt+P` (`PiP`).
  - `F11`: Immersive full-screen mode with an auto-hiding floating HUD.

### 7. Remote / WAN Direct Connect & Invite Links
- **Tailscale & VPN Detection**: Host Control Panel enumerates all active IPv4 interfaces, highlighting Tailscale (`100.64.0.0/10`), ZeroTier, and VPN virtual adapters.
- **1-Click Invite Link**: `[ 📋 Copy Invite Link ]` produces direct connection links (`orchardpane://<ip>:<port>?code=<url-encoded pairing code>`).
- **Direct Connect Bar**: Paste any IP:Port, Tailscale IP, or `orchardpane://` invite URL to connect immediately.

### 8. Moonlight / Parsec-Style Performance HUD
- Press **`F3`** or **`Ctrl+Shift+D`** during a stream to reveal real-time telemetry:
  - 🖥️ **Host Encode**: `~3.2 ms`
  - 🌐 **Network RTT**: Measured round-trip ping time
  - ⚡ **Client WebCodecs Decode**: Measured decode delay
  - 🎯 **Playout Lag**: Measured frame queuing latency
  - **Estimated Glass-to-Glass Latency**: Color-coded Green (`<16ms`), Blue (`<30ms`), or Amber (`≥30ms`).
  - **Packet Loss %** & Dropped Frames counter.

---

## 🛠️ Getting Started

### Prerequisites
- [Rust](https://rust-lang.org/tools/install) (1.80+)
- [Node.js](https://nodejs.org/) (v20+ or v22+)
- Windows 10/11 (for Windows Host/Client) or macOS 14+ (for macOS Host/Client)

### 1. Run in Development Mode
```bash
# Install frontend dependencies
npm install
npm --prefix ui install

# Run the native Tauri desktop app in dev mode
npm run tauri:dev
```

### 2. Run the Full Test Suite
```bash
# Run all workspace unit tests (108+ tests)
cargo test --workspace --exclude orchardpane-tauri

# Verify Tauri IPC command table
npm run check:ipc

# Verify TypeScript typecheck and linting
npm --prefix ui run typecheck
npm --prefix ui run lint
```

### 3. Build Production Binaries
```bash
# 1. Build the sidecar host binary (Windows NVENC/WMF or macOS Swift host)
npm run prepare:win-host

# 2. Build the production Tauri desktop app & installer
npm run tauri:build
```

---

## 📁 Repository Structure

```
orchardpane/
├── android-client/          # Native Android Kotlin client (MediaCodec + SurfaceView)
├── apple-client-core/       # Shared Apple client framework (Pairing, TLS 1.3, OPV1)
├── crates/
│   ├── bonjour-discovery/   # mDNS network discovery and IP interface inspection
│   ├── e2e-tests/           # End-to-end integration and protocol tests
│   ├── input-injector/      # Windows input injection (SendInput)
│   ├── mac-input-bridge/    # Key code translation & modifier mapping
│   ├── orchard-stream/      # OrchardStream tile codecs & settlement engine
│   ├── orchard-transport/   # Low-latency UDP/FEC packet transport & JNI bindings
│   ├── pairing/             # Pinned TLS 1.3 pairing code (PIN mode removed)
│   ├── screen-capture/      # Windows DXGI desktop duplication
│   ├── stream-policy/       # Dynamic resolution ladder & ABR controller
│   └── windows-host/        # In-process Windows capture host (NVENC + WMF MFT fallback)
├── macos-client/            # Native macOS client
├── macos-host/              # Native macOS Swift host (ScreenCaptureKit + VideoToolbox)
├── src-tauri/               # Tauri v2 Rust backend
└── ui/                      # React 19 + TypeScript + Vite frontend
```

---

## 🔒 Permissions & Security

- **Windows Host**: Requires user account permissions to capture the primary display and simulate input via `SendInput`.
- **macOS Host**: Requires **Screen Recording** and **Accessibility** permissions under *System Settings > Privacy & Security*.
- **Mutual Authentication**: The host presents a persistent self-signed certificate over TLS 1.3 that the pairing code pins, and the viewer proves it holds the code's secret token with the `OPA1` challenge.
