# OrchardPane 🍎🪟 (v1.0.0 Complete Codebase)

**OrchardPane** is a lightweight, native-performance, cross-platform open-source VNC / Screen Sharing client built specifically to control multiple headless **Apple Mac Minis** from a **Windows** PC using macOS's built-in Screen Sharing (`TCP :5900`).

## Two Ways to Run OrchardPane

### 1. Instant Zero-Setup Mode (Pure Python — Works Immediately on Windows)
Want to control your two Mac Minis right now without waiting for Rust or C++ build tools? Run the complete standalone application included in the root folder:
```bash
python orchardpane/orchardpane_standalone.py
```
This launches a multi-threaded RFB 3.8 + Apple Remote Desktop (`RFB 003.889` / Security Type 30 Diffie-Hellman + AES-128 & Security Type 2 VNC DES) client engine and opens the interactive **OrchardPane Stage Manager UI** in your browser at `http://127.0.0.1:8765`.

### 2. Native Desktop App Mode (Rust + Tauri v2 + React 19 + WebGPU)
To compile the native `.exe` / `.msi` desktop application with [Rust](https://rust-lang.org/tools/install) and [Node.js](https://nodejs.org/):
```bash
cd orchardpane

# 1. Run all Rust unit tests
cargo test --workspace --exclude orchardpane-tauri

# 2. Launch the native Tauri v2 desktop window (from root or ui/)
npm run tauri:dev
# (or: npm run tauri -- dev)

# 3. Build an optimized standalone Windows .exe / .msi installer
npm run tauri:build
```

## Low-latency video: OrchardStream (macOS host)

Apple's built-in Screen Sharing is a pixel protocol: one full 1080p frame is
8.29 MB, so video tops out at 4-5 fps over Wi-Fi. The `macos-host/` directory
contains a native Swift host that captures with **ScreenCaptureKit**, encodes
with **VideoToolbox H.264**, and streams at 60 fps for roughly 10-25 Mbps.

On the Mac:

```bash
cd macos-host
swift build -c release
.build/release/orchardpane-host --encodetest --seconds 2   # no permission needed
.build/release/orchardpane-host --selftest --seconds 5     # needs Screen Recording
.build/release/orchardpane-host --port 5901 --bitrate 20000
```

In the Windows app, click **OrchardStream beta** (bottom right), enter the Mac's
IP address and port `5901`, and connect. See `macos-host/README.md` for
permissions and `macos-host/PROTOCOL.md` for the wire format.

Requirements: macOS 13+, Screen Recording and Accessibility permissions. The
host package is compiled against a real macOS 14 SDK in CI on every push, and the
Windows client has been verified end-to-end against a replayed 1280x720p60 H.264
stream (60 fps decoded, mouse/keyboard forwarded).
