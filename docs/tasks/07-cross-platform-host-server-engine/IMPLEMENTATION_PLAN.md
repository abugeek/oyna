# Task 07: Cross-Platform Host (Server) Engine — Screen Capture, Input Injection & RFB/mDNS Hosting

## 1. Objective
Transform OrchardPane from a viewer-only client into a **unified bidirectional Host & Viewer** so any user on Windows, macOS, or Linux can click **"Share My Screen / Host This PC"** and allow other devices running OrchardPane (or any standard VNC / macOS Screen Sharing client) to discover, join, view, and remotely control this machine.

---

## 2. Architectural Overview

```mermaid
flowchart TD
    subgraph HostMachine["OrchardPane Host Mode (Windows / macOS / Linux)"]
        CAP["crates/screen-capture\n- Windows: DXGI Desktop Duplication & Windows.Graphics.Capture\n- macOS: ScreenCaptureKit\n- Linux: PipeWire / XShm"]
        DIFF["Dirty-Tile Differ & Damage Tracker\n(64x64 SIMD Block Hash + OS Move/Dirty Rects)"]
        INJ["crates/input-injector\n- Windows: Win32 SendInput\n- macOS: CGEventPost\n- Linux: uinput / XTest"]
        SRV_RFB["RFB 3.8 Server Listener (:5900 / :5901)\n(ZRLE + Zlib + CopyRect + RichCursor + ContinuousUpdates)"]
        SRV_MDNS["mDNS Advertiser\n(_orchardpane._tcp.local. & _rfb._tcp.local.)"]
        ACL["Session Security & Access Control\n(One-Time 6-Digit PIN, Password, View-Only vs Full Control)"]
    end

    CAP --> DIFF
    DIFF --> SRV_RFB
    SRV_RFB --> ACL
    ACL --> INJ
    SRV_MDNS -.->|"Auto-Discovered on LAN"| SRV_RFB
```

---

## 3. New Workspace Crates & Responsibilities

### 3.1 `crates/screen-capture` — High-FPS Hardware Screen & Window Capture
Expose a unified async trait `ScreenCapturer`:
```rust
pub struct CaptureFrame {
    pub width: u16,
    pub height: u16,
    pub stride: usize,
    pub bgra_pixels: Vec<u8>,
    pub dirty_rects: Vec<Rect>,
    pub cursor_shape: Option<CursorShape>,
    pub cursor_pos: Option<(u16, u16)>,
    pub timestamp_us: u64,
}

pub enum CaptureTarget {
    Monitor(u32),
    Window(u64),
}
```
- **Windows Backend (`#[cfg(target_os = "windows")]`)**:
  1. **Primary**: **DXGI Desktop Duplication API (`IDXGIOutputDuplication`)** via the `windows` crate (`Win32::Graphics::Dxgi`).
     - Zero-copy GPU staging texture readback at 60–144Hz.
     - Directly queries hardware dirty rectangles (`GetFrameDirtyRects`) and scroll/move rectangles (`GetFrameMoveRects` → mapped directly to RFB `CopyRect (1)`!) so unchanged screen regions consume **0% CPU and 0 network bytes**!
     - Extracts hardware cursor shape and position via `DXGI_OUTDUPL_FRAME_INFO.PointerPosition`.
  2. **Secondary (Per-Window Capture & HDR/Multi-GPU Fallback)**: **`Windows.Graphics.Capture` (`GraphicsCaptureSession`)** so users can share a single application window instead of their entire monitor, and optionally exclude the OrchardPane window itself (`SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)`) so even if a user looks at OrchardPane while hosting, **it is impossible to trigger a mirror effect**!
- **macOS Backend (`#[cfg(target_os = "macos")]`)**:
  - `ScreenCaptureKit` (`SCStream`) with `excludingApplications` set to exclude OrchardPane's own window if desired, delivering IOSurface/CVPixelBuffer frames + dirty rects at 60–120fps.
- **Linux Backend (`#[cfg(target_os = "linux")]`)**:
  - X11 `XShmGetImage` + `XDamage` extension on Xorg, and XDG Desktop Portal `ScreenCast` + `PipeWire` on Wayland.

### 3.2 `crates/input-injector` — Low-Latency OS Input Synthesis
Expose a unified trait `InputInjector`:
- **Windows (`#[cfg(target_os = "windows")]`)**:
  - Uses Win32 `SendInput` (`INPUT_MOUSE` with `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` normalized to `0..65535` across the selected monitor bounds, `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL`, and `INPUT_KEYBOARD` with `KEYEVENTF_SCANCODE | KEYEVENTF_UNICODE`).
  - Translates incoming X11/RFB `keysym`s (both standard ASCII/X11 keysyms and macOS Command/Option keysyms when a Mac views a Windows PC!) into native Windows Virtual-Key (`VK_*`) and hardware scan codes.
  - Automatically releases all injected modifier keys (`VK_CONTROL`, `VK_MENU`, `VK_SHIFT`, `VK_LWIN`) when a guest session disconnects!
- **macOS (`#[cfg(target_os = "macos")]`)**:
  - Uses `CGEventCreateMouseEvent` / `CGEventCreateKeyboardEvent` + `CGEventPost(kCGHIDEventTap, ...)`.

### 3.3 RFB 3.8 Server Engine in `crates/rfb-protocol/src/server.rs`
Extend `crates/rfb-protocol` so OrchardPane can **serve** RFB 3.8 over TCP (default port `5900`, or automatic fallback to `5901..5910` if another VNC server is bound to `5900`, advertised accurately via mDNS):
1. **Handshake & Authentication**:
   - Sends `RFB 003.008\n`.
   - Supports Security Type `2` (VNC Challenge-Response using a user-configured password or dynamically generated **6-digit One-Time Session PIN**) and TLS-wrapped RFB (`VeNCrypt` Security Type `19`).
2. **Multi-Client Broadcast Hub (`tokio::sync::broadcast` + Per-Client Encoder)**:
   - Up to `N` viewers can connect simultaneously to the same Windows/Mac host!
   - Each connected viewer has its own `Zlib` / `ZRLE` `flate2::Compress` dictionary state and negotiates its preferred encodings (`ZRLE (16)`, `Zlib (6)`, `CopyRect (1)`, `Raw (0)`, `RichCursor (-239)`, `CursorPos (-232)`, `DesktopSize (-223)`, `ContinuousUpdates (-313)`).
3. **SIMD 64×64 Dirty-Tile Encoder**:
   - Even when the OS capture backend does not provide hardware dirty rects, compare the previous frame and current frame in 64×64 tiles using fast 64-bit chunk comparison (`u64` / AVX2 / NEON), encoding **only modified 64×64 tiles** via ZRLE (`encode_zrle_tile` choosing solid color `1`, packed palette `2..=16`, or plain RLE `128`).

---

## 4. Step-by-Step Implementation Plan

### Step 1: Scaffold `crates/screen-capture` and Implement Windows DXGI + WDA Anti-Mirror Protection
1. Create `crates/screen-capture` and add it to workspace `Cargo.toml`.
2. Implement `enumerate_displays() -> Vec<DisplayInfo>` (returning monitor ID, name, resolution, refresh rate, DPI scale, primary flag).
3. Implement `DxgiCapturer::new(monitor_index)` capturing dirty rects, move rects, and hardware cursor shape/position.
4. Implement `exclude_window_from_capture(hwnd: isize, exclude: bool)` using Win32 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (`0x00000011`) on the OrchardPane Tauri window handle so OrchardPane's own UI is invisible to screen capture loops!

### Step 2: Scaffold `crates/input-injector` and Implement Windows `SendInput`
1. Create `crates/input-injector` and add it to workspace `Cargo.toml`.
2. Map RFB pointer masks (left/middle/right/scroll vertical/horizontal/side buttons) and X11 `keysym`s to Win32 `SendInput`.
3. Enforce a per-guest permission flag (`GuestPermission { allow_mouse: bool, allow_keyboard: bool, allow_clipboard: bool }`) so the host user can toggle any connected viewer between **View-Only (Screen Share)** and **Full Remote Control** in real time!

### Step 3: Implement `crates/rfb-protocol/src/server.rs` & ZRLE Tile Encoder
1. Implement `encode_zrle_rect(rgba: &[u8], w: u16, h: u16, compressor: &mut Compress) -> Vec<u8>`:
   - Splits rect into 64×64 tiles.
   - Detects solid-color tiles (1 CPIXEL = 3 bytes!), small palettes (`2..=16` colors for crisp UI/text!), RLE runs (`128`/`130..=255`), or raw CPIXEL (`0`), then compresses with `FlushCompress::Sync`.
2. Implement `HostServer::start(config: HostConfig)` accepting incoming TCP connections, authenticating via PIN/password, and streaming frames via `ContinuousUpdates` or `FramebufferUpdateRequest`.

### Step 4: Advertise Host via mDNS (`crates/bonjour-discovery`)
1. Add `HostAdvertiser::register(instance_name, port, os_kind, host_uuid)` in `crates/bonjour-discovery` using `mdns_sd::ServiceDaemon::register()`.
2. Advertise both `_rfb._tcp.local.` (so macOS Finder `⌘+K vnc://...` and third-party VNC viewers discover the Windows PC automatically!) and `_orchardpane._tcp.local.` with TXT records (`os=windows`, `ver=1.0`, `uuid=<machine-uuid>`, `codecs=zrle,h264,hevc`).
3. Store `host_uuid` in `AppState` so the local scanner **always ignores its own `host_uuid`** in addition to its local IP set!

### Step 5: Wire Tauri Host Mode Commands & Floating Host Status Pill (`src-tauri` + `ui/`)
1. Expose Tauri commands:
   - `list_local_displays() -> Result<Vec<DisplayInfo>, String>`
   - `start_hosting(config: StartHostRequest) -> Result<HostStatus, String>`
   - `stop_hosting() -> Result<(), String>`
   - `kick_guest(guest_id: String) -> Result<(), String>`
   - `set_guest_permission(guest_id: String, view_only: bool) -> Result<(), String>`
2. Add a **"Host This PC (Share Screen)"** panel in the UI sidebar showing:
   - Monitor / Window picker.
   - Auto-generated 6-digit One-Time PIN (with copy button) or custom password.
   - Mode toggle: **Screen Share (View-Only)** vs **Remote Control (Mouse + Keyboard)**.
   - Live list of connected viewers with IP, FPS, and a **Disconnect / Revoke Control** button.

---

## 5. Verification & Acceptance Criteria
- [ ] Starting **Host Mode** on Windows PC #1 advertises the PC on the LAN and allows Windows PC #2 (or a Mac via built-in Screen Sharing / OrchardPane) to discover and connect to Windows PC #1.
- [ ] Enabling `WDA_EXCLUDEFROMCAPTURE` prevents the OrchardPane window from being captured in the shared stream.
- [ ] Switching a connected guest from **Full Control** to **View-Only** immediately blocks remote mouse/keyboard injection while keeping the video stream live.
- [ ] Stopping Host Mode or disconnecting a guest cleanly releases any held modifier keys on the host OS.
