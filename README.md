# Oyna 🍎🪟📱
### Unified Remote Desktop, Screen Sharing & Low-Latency Game Streaming Studio

**Oyna** is an ultra-low-latency, cross-platform remote desktop and screen sharing studio built in Rust and 100% native client/host applications for Windows (WinUI 3), macOS (AppKit), iOS (Swift), and Android (Kotlin). Designed to aggregate all your devices (Windows PCs, Apple Macs, Android devices) onto a single screen, Oyna is built for low-latency gaming, sharp text for coding, and pairing by comparing a 6-digit code and emblem on both screens.

---

## ⚡ Key Capabilities

### 1. Unified Hardware-Accelerated Streaming Core
- **Windows Host & Client**: Direct in-process DXGI Desktop Duplication with Nvidia NVENC (H.264/AV1) and WMF MFT fallback; native WinUI 3 viewer with Direct3D 11 / Media Foundation presentation.
- **macOS Host & Client**: Native ScreenCaptureKit capture and AppKit viewer with VideoToolbox hardware HEVC/H.264 encoding and panel-refresh synchronization (up to 144 Hz).
- **iPhone and iPad**: Native Swift app with hardware video decoding. It can also share its own screen, view only.
- **Android**: Native Kotlin app with `MediaCodec` hardware decoding and touchscreen/gamepad input. It can also share its own screen.

### 2. Pinned Pairing & LAN Auto-Discovery
- **mDNS Auto-Discovery**: Hosts automatically advertise `_oyna._tcp` over Bonjour/mDNS, populating nearby devices into an interactive dashboard on startup.
- **Pairing code**: A host shows a long code (its certificate pin plus a secret token). Viewers pin the certificate and authenticate inside an encrypted **TLS 1.3** tunnel. The old 6-digit PIN mode was removed because it was not secure; devices now pair by comparing a 6-digit code and emblem on both screens, see `docs/design/phase-0-core-and-trust.md`.

### 3. Dual Optimization Presets: Desk Mode vs. Game Mode
- **💼 Desk Mode (60 fps)**: High-quality constant-quality encoding (high CQ target) tuned for sharp text in IDEs, code editors, and spreadsheets. Video is 4:2:0.
- **🎮 Game Mode (120/144 fps)**: Low-latency CBR rate control with a single-frame VBV buffer and immediate packet pacing. The target is 20 ms or less at 120 fps (see `docs/roadmap.md`); it has not been measured with a camera yet.
- **Pointer Lock Camera Look**: Automatically engages pointer capture sending protocol `action: 4` signed relative mouse deltas (`dx`/`dy`) for true 3D/FPS game camera control.

### 4. Controller & Gamepad Streaming
- Forwards Xbox, DualShock / DualSense, Switch, and generic Bluetooth/USB controllers directly to the remote host.
- Reads analog stick axes (`-32768..32767`), analog triggers (`0..255`), and 16 digital button masks into a compact 13-byte binary datagram.

### 5. High-Fidelity Audio Loopback Playout
- Captures host system audio with **WASAPI loopback** (Windows) or **CoreAudio loopback** (macOS).
- Compresses audio via low-latency **Opus** at 48 kHz stereo.
- Decoded and scheduled in the native client engines with drift compensation and mute controls.

### 6. Drop and Continuity
- **Drop**: Send photos and files between your devices. My Devices receive them directly; Saved devices ask first.
- **Show my screen here**: Start sharing from the device you are holding instead of opening it from the other one.
- **Clipboard**: Copy text and pictures between devices during a session.

### 7. Remote / WAN Direct Connect & Invite Links
- **Tailscale & VPN Detection**: Host Control Panel enumerates all active IPv4 interfaces, highlighting Tailscale (`100.64.0.0/10`), ZeroTier, and VPN virtual adapters.
- **Direct Connect**: Connect directly via IP:Port, Tailscale IP, or `oyna://` invite URL.

---

### Watch in a browser (controlled-LAN prototype)

Share one desktop window with an approved guest using the [browser helper](tools/browser-watch/README.md). The guest needs a browser and a single-use link. Network use requires an already trusted HTTPS certificate. See the [security review and release gates](docs/plans/browser-watch-security.md).

## 🛠️ Getting Started

### Prerequisites
- [Rust](https://rust-lang.org/tools/install) (1.99.1+)
- Platform development tools:
  - **Windows**: Visual Studio 2022+ with Windows App SDK workload, .NET 8 SDK
  - **macOS / iOS**: Xcode 15+ and Command Line Tools
  - **Android**: Android Studio / Android SDK & NDK, JDK 17+

### 1. Build Native Client & Host Applications
- **Windows (WinUI 3)**:
  ```powershell
  dotnet build windows-app/Oyna.WinUI.sln
  ```
- **macOS**:
  ```bash
  macos-host/build.sh
  ```
- **Android**:
  ```bash
  cd android-client && ./gradlew assembleDebug
  ```
- **iOS**:
  ```bash
  cd ios-client && ./build.sh
  ```

### 2. Run the Full Rust Test Suite
```bash
cargo test --workspace
```

### 3. Lint & Format
```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

---

## 📁 Repository Structure

```
oyna/
├── android-client/          # Native Android Kotlin client (MediaCodec + SurfaceView)
├── apple-client-core/       # Shared Apple client framework (Pairing, TLS 1.3, OYN1)
├── crates/
│   ├── bonjour-discovery/   # mDNS network discovery and IP interface inspection
│   ├── core/                # Core domain types and identity
│   ├── core-ffi/            # UniFFI bindings for core domain
│   ├── device/              # Device management and persistent trust store
│   ├── e2e-tests/           # End-to-end integration and protocol tests
│   ├── host/                # Unified host engine
│   ├── host-ffi/            # UniFFI bindings for host engine
│   ├── host-macos/          # macOS ScreenCaptureKit host implementation
│   ├── input-injector/      # Windows input injection (SendInput)
│   ├── mac-input-bridge/    # Key code translation & modifier mapping
│   ├── oyna-stream/         # OynaStream tile codecs & settlement engine
│   ├── oyna-transport/      # Low-latency UDP/FEC packet transport & JNI bindings
│   ├── oyna-win-ffi/        # Windows C-ABI FFI layer for WinUI
│   ├── pairing/             # Pinned TLS 1.3 pairing code
│   ├── protocol/            # Framing and message contracts
│   ├── screen-capture/      # Windows DXGI desktop duplication
│   ├── stream-policy/       # Dynamic resolution ladder & ABR controller
│   ├── viewer/              # Cross-platform viewer engine
│   ├── viewer-ffi/          # UniFFI bindings for viewer engine
│   ├── win-presenter/       # Windows D3D11 / Media Foundation hardware presenter
│   └── windows-host/        # In-process Windows capture host (NVENC + WMF MFT fallback)
├── ios-client/              # Native iOS Swift client (iPhone & iPad)
├── macos-host/              # Native macOS unified app (ScreenCaptureKit host + native viewer)
└── windows-app/             # Native Windows WinUI 3 client application
```

---

## 🔒 Permissions & Security

- **Windows Host**: Requires user account permissions to capture the primary display and simulate input via `SendInput`.
- **macOS Host**: Requires **Screen Recording** and **Accessibility** permissions under *System Settings > Privacy & Security*.
- **Mutual Authentication**: The host presents a persistent self-signed certificate over TLS 1.3 that the pairing code pins, and the viewer proves it holds the code's secret token with the `OPA1` challenge.
