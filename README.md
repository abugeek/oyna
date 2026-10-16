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

# 1. Run all Rust unit tests across rfb-protocol, mac-input-bridge, and bonjour-discovery
cargo test --workspace --exclude orchardpane-tauri

# 2. Launch the native Tauri v2 desktop window
cd ui
npm install
npm run tauri dev

# 3. Build an optimized standalone Windows .exe / .msi installer
npm run tauri build
```
