# OrchardPane: Architecture Blueprint & Step-by-Step AI Agent Prompt Playbook

## 1. Executive Summary & Project Identity

**Project Name**: **OrchardPane** (verified unoccupied across GitHub, [crates.io](https://www.google.com/search?q=https%3A%2F%2Fcrates.io%2F), and web registries)  
**Concept**: A lightweight, native-performance, cross-platform open-source remote desktop app engineered specifically to control a cluster of headless **Apple Mac Minis** from a **Windows** workstation using macOS's built-in Screen Sharing (`TCP :5900`) — while delivering a fluid, native macOS user experience on Windows.

| Architectural Layer | Selected Technology | Why It Outperforms TightVNC on Windows → Mac |
| :--- | :--- | :--- |
| **Systems Core & Networking** | [Rust](https://www.google.com/search?q=https%3A%2F%2Frust-lang.org%2F) + [Tokio](https://www.google.com/search?q=https%3A%2F%2Ftokio.rs%2F) | Zero garbage collection pauses, non-blocking TCP sockets (`TCP_NODELAY`), and concurrent background streams to both Mac Minis simultaneously. |
| **Desktop Shell & IPC** | [Tauri v2](https://www.google.com/search?q=https%3A%2F%2Fv2.tauri.app%2F) | 20–50x smaller binary footprint than Electron, native OS window hooks for intercepting Windows system shortcuts (`Win+Space`, `Alt+Tab`), and direct shared-memory buffer streaming. |
| **GPU Rendering Pipeline** | [wgpu](https://www.google.com/search?q=https%3A%2F%2Fwgpu.rs%2F) (DirectX 12 on Windows, Metal on macOS) | Zero-copy RGBA texture uploads, custom WGSL Lanczos3 Retina downscaling shader, and a local 0ms hardware cursor overlay. |
| **Protocol Engine** | [RFC 6143 (RFB 3.8)](https://www.google.com/search?q=https%3A%2F%2Fwww.rfc-editor.org%2Finfo%2Frfc6143%2F) + [Apple Remote Desktop DH Auth](https://www.google.com/search?q=https%3A%2F%2Fsupport.apple.com%2Fen-ca%2Fguide%2Fremote-desktop%2Fapdfe8e386b%2Fmac) | Negotiates Apple's `RFB 003.889` handshake, logs in with your native macOS account via Security Type 30 (`0x1E`), and decodes persistent `ZRLE (16)` / `Zlib (6)` streams. |
| **LAN Auto-Discovery** | [mdns-sd](https://www.google.com/search?q=https%3A%2F%2Fcrates.io%2Fcrates%2Fmdns-sd) (`_rfb._tcp.local.`) | Automatically finds both headless Mac Minis via Bonjour without static IP configuration and measures live `:5900` TCP latency. |
| **Headless Retina Companion** | [BetterDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fwaydabber%2Fbetterdisplay) / [FreeDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fhuberdf%2FFreeDisplay) | Creates a virtual HiDPI display on each headless Mac Mini so macOS enables full Metal GPU hardware acceleration without physical HDMI monitors. |

## 2. Why TightVNC Struggles with Headless Mac Minis (And How OrchardPane Fixes It)

1. **Apple's `RFB 003.889` Handshake & Security Type 30 (`0x1E`)**:
   - macOS's built-in Screen Sharing server sends the non-standard banner `RFB 003.889\n` ([noVNC Issue #58](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fnovnc%2FnoVNC%2Fissues%2F58), [TigerVNC Issue #51](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2FTigerVNC%2Ftigervnc%2Fissues%2F51)). When you connect with a legacy VNC password (Security Type 2), macOS throttles session capabilities and requires enabling the insecure legacy "VNC viewers may control screen with password" checkbox.
   - **OrchardPane** implements **Security Type 30 (Apple Remote Desktop Diffie-Hellman)**: a 1024-bit Diffie-Hellman key exchange (`g`, `p`, `A`), MD5 shared-secret hashing, and AES-128-ECB encryption of your 64-byte padded macOS username and password.
2. **Persistent Zlib / ZRLE Dictionary State**:
   - macOS Screen Sharing compresses dirty 64x64 tiles using **ZRLE (Encoding 16)** and **Zlib (Encoding 6)** over a single continuous `zlib` dictionary per connection.
3. **Windows-to-Mac Input Friction**:
   - On Windows, physical muscle memory uses `Ctrl+C`/`Ctrl+V`, discrete 120-unit mouse wheel notches, and `Alt+Tab`. OrchardPane's `mac-input-bridge` crate translates Windows modifiers into macOS `Command (⌘)` (`0xFFE7`) and `Option (⌥)` (`0xFFE9`), keeps `Right Ctrl` as genuine Unix `Control (⌃)` (`0xFFE4`) for `Ctrl+C` in Terminal, and runs a 120Hz exponential-decay kinetic scroll physics loop.
4. **Headless Mac Mini GPU Throttling**:
   - When a Mac Mini boots with no monitor plugged in, macOS disables the hardware display pipeline and locks the screen to `1024x768` at 30Hz. Installing [BetterDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fwaydabber%2Fbetterdisplay) or [FreeDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fhuberdf%2FFreeDisplay) on each Mac Mini (or plugging in a $5 HDMI 4K dummy plug) activates a virtual `2560x1440 HiDPI` Retina framebuffer with full Metal GPU acceleration.

## 3. Step-by-Step AI Coding Agent Prompt Playbook

Use these 10 sequential prompts in **Cursor**, **Claude Code**, **Windsurf**, or **Cline** after running `python orchardpane_bootstrap.py` to build, expand, and package **OrchardPane** on your Windows PC.

### Phase 1: Workspace Initialization & Verification
Paste this prompt first so your AI coding agent indexes the scaffolded repository and verifies the Rust workspace:

> **Prompt 1 — Verify Workspace & Core Unit Tests**  
> "Inspect the `orchardpane` workspace generated by `orchardpane_bootstrap.py`. Review `Cargo.toml`, `crates/rfb-protocol`, `crates/mac-input-bridge`, `crates/bonjour-discovery`, and `src-tauri`. Run `cargo test --workspace --exclude orchardpane-tauri` to verify all unit tests pass, and add comprehensive unit tests for `authenticate_apple_ard` packet framing and `FrameDecoder::blit_rect` boundary clipping."

### Phase 2: Complete ZRLE & Tight + JPEG Turbo Decoder (`crates/rfb-protocol`)
macOS Screen Sharing uses ZRLE subencodings (`0..=127` for raw/solid/packed palettes and `128..=255` for plain and palette RLE) as well as Apple's adaptive JPEG frames:

> **Prompt 2 — Full RFC 6143 Section 7.7.6 ZRLE Subencoding Decoder**  
> "In `crates/rfb-protocol/src/decoder.rs`, expand `decode_zrle_tiles` to implement the complete RFC 6143 Section 7.7.6 ZRLE specification for 24-bit `CPIXEL` (3 bytes per pixel in little-endian BGR order):  
> 1. Subencoding `0`: Raw 64x64 tile (`width * height * 3` bytes).  
> 2. Subencoding `1`: Solid single-color tile (`3` bytes).  
> 3. Subencodings `2..=16`: Packed palette tiles (1, 2, or 4 bits per pixel packed MSB-first into rows aligned to byte boundaries).  
> 4. Subencoding `128`: Plain RLE (`CPIXEL` followed by variable-length run length `1 + sum(255) + final_byte`).  
> 5. Subencodings `130..=255`: Palette RLE (`palette_size = subencoding - 128`, palette of `CPIXEL`s, followed by pixel indices where bit 7 indicates an RLE run).  
> Write property-based and deterministic unit tests for every subencoding branch."

### Phase 3: Apple `ExtendedDesktopSize` & Multi-Monitor Selection
If a Mac Mini has multiple virtual displays, macOS sends `ExtendedDesktopSize (-308)`:

> **Prompt 3 — ExtendedDesktopSize (`-308`) & ContinuousUpdates (`-313`)**  
> "In `crates/rfb-protocol`, implement support for the `ContinuousUpdates (-313)` server message (`EnableContinuousUpdates` client message type `150`) and `ExtendedDesktopSize (-308)` pseudo-encoding. When the server sends `EndOfContinuousUpdates` (message type `150`), automatically enable continuous updates for `(0, 0, width, height)` so OrchardPane achieves 60fps push-based frame delivery without polling latency."

### Phase 4: Low-Level Windows Hook for Native Mac Shortcuts (`src-tauri` + `mac-input-bridge`)
By default, Windows intercepts `Win+Space`, `Alt+Tab`, and `Win+Tab` before a normal window can see them:

> **Prompt 4 — Windows Low-Level Keyboard Hook (`WH_KEYBOARD_LL`) when Viewport is Focused**  
> "In `crates/mac-input-bridge` and `src-tauri`, add a Windows-only module (`#[cfg(target_os = "windows")]`) using the `windows` crate (`SetWindowsHookExW` with `WH_KEYBOARD_LL`) that activates **only** when the OrchardPane window is focused and the cursor is inside the Mac viewport. Intercept:  
> - `Alt + Tab` -> send `Command (⌘) + Tab` to the active Mac Mini (switches macOS apps instead of Windows apps).  
> - `Win + Space` or `Alt + Space` -> send `Command (⌘) + Space` (opens macOS Spotlight).  
> - `Ctrl + Win + Left/Right` -> send `Control (⌃) + Left/Right` (switches macOS Spaces).  
> - `Ctrl + Backtick (\`)` -> handled locally by OrchardPane to flip active focus between Mac Mini #1 and Mac Mini #2.  
> Ensure the hook cleanly releases all pressed modifiers on focus loss (`WM_KILLFOCUS`) so keys never stick on the remote Mac."

### Phase 5: 120Hz Trackpad Inertia & Pixel-Smooth Scroll Synthesizer

> **Prompt 5 — High-Frequency Smooth Scroll & Mouse Back/Forward Gesture Loop**  
> "In `crates/mac-input-bridge` and `src-tauri`, wire a 120Hz (`8.33ms` interval) Tokio ticker that calls `MacInputBridge::step_inertia()` and emits RFB scroll button pulses (buttons `4/5` for vertical scroll, buttons `6/7` for horizontal scroll) at the current cursor `(x, y)`. Also map Windows mouse side buttons (`XButton1` / `XButton2`) to macOS browser/Finder Back (`⌘ + [`) and Forward (`⌘ + ]`), and middle-click drag to macOS Space switching (`⌃ + Left/Right`) or Mission Control (`⌃ + Up`)."

### Phase 6: Zero-Copy IPC & WebGPU Lanczos3 Renderer (`ui/` + `src-tauri`)
Base64 JSON serialization over IPC is slow for 1440p/4K frames. Tauri v2 supports raw binary `tauri::ipc::Response`:

> **Prompt 6 — Binary Frame Channel & WebGPU Texture Streaming**  
> "Upgrade the frame transport between `src-tauri` and `ui/` to use Tauri v2's binary `Channel<tauri::ipc::InvokeResponseBody>` (raw `Vec<u8>` header `[x: u16, y: u16, w: u16, h: u16]` + RGBA payload) with zero JSON/Base64 encoding. In `ui/src/components/WebGpuViewport.tsx`, initialize a WebGPU `GPUDevice`, create a `GPUTexture` matching the Mac Mini's framebuffer dimensions, and upload dirty rectangles directly via `device.queue.writeTexture()` rendered through `ui/src/shaders/retina_lanczos.wgsl`."

### Phase 7: Local 0ms Hardware Cursor (`RichCursor` + `CursorPos`)
Networked mouse cursors feel sluggish when you wait for the remote server to repaint the pointer into the framebuffer:

> **Prompt 7 — Zero-Latency Local Hardware Cursor Overlay**  
> "In `crates/rfb-protocol/src/decoder.rs`, parse `RichCursor (-239)` bitmaps + bitmasks into an RGBA cursor sprite with hotspot `(x, y)` and emit it to the frontend via a dedicated Tauri event `mac-cursor-shape`. Hide the remote framebuffer cursor via `CursorPos (-232)` and set the HTML canvas CSS `cursor: url(...) x y, auto` so the macOS pointer moves at the Windows monitor's native 120Hz/144Hz refresh rate with 0ms perceived latency."

### Phase 8: Dual-Mac "Stage Manager" & Universal Control Edge-Switching
Since you have **two headless Mac Minis**, OrchardPane can switch between them just by sliding your mouse to the edge or pressing `Ctrl + Backtick`:

> **Prompt 8 — Live Dual-Mac Stage Manager & Screen-Edge Portal ("Universal Control")**  
> "Enhance `src-tauri` and `ui/` so both Mac Mini #1 and Mac Mini #2 remain connected concurrently:  
> 1. The **active** Mac Mini streams at full 60fps `ContinuousUpdates`.  
> 2. The **background** Mac Mini requests a low-bandwidth incremental thumbnail update every `500ms` (2fps) rendered inside the Stage Manager sidebar card.  
> 3. Implement an optional **Edge Portal** feature: when enabled, pushing the mouse cursor against the left or right edge of the viewport for `120ms` seamlessly warps control from Mac Mini #1 to Mac Mini #2."

### Phase 9: Bidirectional Clipboard & Credential Keychain (`windows-credentials`)

> **Prompt 9 — Bidirectional Clipboard Sync & Windows Credential Manager**  
> "Add automatic bidirectional clipboard synchronization between Windows (`arboard` or `tauri-plugin-clipboard-manager`) and the active Mac Mini (`ClientCutText` type `6` / `ServerCutText` type `3`) whenever the OrchardPane window gains or loses focus. Store each Mac Mini's Apple Remote Desktop username and password securely in the native Windows Credential Locker using the `keyring` crate so reconnects on startup are 1-click."

### Phase 10: Native Windows Installer & GitHub Open-Source Release Pipeline

> **Prompt 10 — Release Optimization, Custom Icon & GitHub Actions CI**  
> "Configure `Cargo.toml` with `[profile.release]` (`lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`) for maximum SIMD decoding speed and a sub-8MB binary. Add a `.github/workflows/release.yml` workflow that builds and signs Windows `.msi` / NSIS `.exe` and macOS `.dmg` installers via `tauri-action`, and runs `cargo clippy -- -D warnings` and `cargo test` on every pull request."

## 4. Headless Mac Mini Setup Checklist (Do This Once on Both Mac Minis)

To unlock 60fps Metal GPU hardware acceleration and crisp Retina text on your two headless Mac Minis without connecting physical monitors:

1. **Enable Built-In Screen Sharing**:
   - Open **System Settings → General → Sharing → Screen Sharing** and toggle it **ON**.
   - Click the `(i)` info button: leave **"Allow access for: All users (or Administrators)"** enabled so OrchardPane can authenticate via **Apple Remote Desktop Diffie-Hellman (Security Type 30)** using your normal macOS login.
2. **Add a Virtual HiDPI Display (Eliminates 1024x768 Software Rendering)**:
   - Install [BetterDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fwaydabber%2Fbetterdisplay) (`brew install --cask betterdisplay`) or the open-source [FreeDisplay](https://www.google.com/search?q=https%3A%2F%2Fgithub.com%2Fhuberdf%2FFreeDisplay) on both Mac Minis.
   - Create a **Virtual Screen** with aspect ratio `16:9` (matching your Windows monitor), enable **HiDPI**, set resolution to `1920x1080 HiDPI` or `2560x1440 HiDPI`, and check **"Connect virtual screen at login"**.
3. **Disable Sleep When Headless**:
   - Run `sudo pmset -a sleep 0 displaysleep 0 disksleep 0` in Terminal on both Mac Minis so they stay instantly reachable over Bonjour (`_rfb._tcp.local.`).
