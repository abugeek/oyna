# Task 09: Modern Pro-Studio UI/UX, Multi-Peer Matrix View, Audio & File Transfer

## 1. Objective
Elevate OrchardPane's user interface and feature set into a **best-in-class unified Remote Desktop & Screen Sharing Studio** that surpasses single-OS and legacy VNC viewers in design polish, multi-machine ergonomics, observability, and daily workflow productivity.

---

## 2. UI/UX & Feature Enhancements Overview

```mermaid
flowchart TD
    subgraph StudioShell["OrchardPane Studio UI (ui/src/)"]
        SIDEBAR["Collapsible Stage Manager Sidebar\n- Live 2fps Peer Thumbnails\n- Host This PC (Share Screen) Card\n- Saved & Discovered Peers with OS Badges"]
        TOPBAR["Context-Aware Header & Floating Fullscreen HUD\n- Dynamic OS Actions (macOS vs Windows/Linux)\n- Monitor Picker (All Displays / Display 1 / Display 2)\n- Quality Preset & Audio/Mic Toggle\n- View Mode Switcher (Single / Split 1x2 / Matrix 2x2)"]
        VIEWPORT["Multi-Peer Viewport Canvas\n- WebGPU Lanczos3 + CAS Renderer\n- Edge Portal Visual Glow Indicator\n- Real-Time Stats HUD (FPS, RTT, Mbps, Codec, Decode ms)\n- Drag-and-Drop File Transfer Overlay"]
        CMD["Quick Command Palette (Ctrl + K)\n- Instant Peer Switch, Gestures, Host Controls, Settings"]
    end

    SIDEBAR --> VIEWPORT
    TOPBAR --> VIEWPORT
    CMD --> VIEWPORT
```

---

## 3. Detailed Feature Specifications

### 3.1 Multi-Layout Workspace: Single View, Side-by-Side Split (`1×2`), and Quad Matrix (`2×2`)
Currently, [`ui/src/App.tsx`](../../../ui/src/App.tsx) only renders one `<MacViewport>` at a time (`activeMac`).
- **Enhancement**:
  1. **Single Focus Mode (`1×1`)**: Active peer streams at 60–144fps in the main viewport; background connected peers stream 2fps live mini-previews directly inside their sidebar cards!
  2. **Side-by-Side Split View (`1×2`)**: View and control two machines simultaneously (e.g., Windows Workstation + Mac Mini, or Mac Mini #1 + Mac Mini #2) side by side. Moving the cursor from the left pane to the right pane automatically switches keyboard focus to the hovered machine!
  3. **Quad Matrix Wall (`2×2`)**: Monitor up to 4 connected machines simultaneously in a 2×2 grid, clicking or pressing `Ctrl + 1..4` to maximize any pane.
  4. **Detachable Picture-in-Picture (PiP) Window**: Pop any connected peer into a secondary native Tauri window (`WebviewWindowBuilder`) so users with dual physical monitors can place Remote Machine #1 on Monitor 1 and Remote Machine #2 fullscreen on Monitor 2!

### 3.2 Immersive Fullscreen Mode with Auto-Hiding Floating HUD Pill
- In standard windowed mode, Windows title bars and the OrchardPane sidebar reduce usable screen area.
- **Enhancement**:
  - Add a **Fullscreen (`F11` or toolbar button)** mode using `@tauri-apps/api/window` (`getCurrentWindow().setFullscreen(true)`) and collapsible sidebar (`Ctrl + B`).
  - When in Fullscreen mode, hide the sidebar and top header completely so the remote desktop fills 100% of the monitor (`1:1` pixel mapping!).
  - Render a sleek translucent **Floating HUD Pill** pinned to the top-center edge that auto-hides after 2 seconds and slides down when the cursor hovers at `y === 0` for `250ms` (with peer switcher tabs, monitor picker, OS shortcut buttons, quality selector, and Exit Fullscreen button).

### 3.3 Multi-Monitor Switcher & Virtual Display Companion Controls
- When a remote host has multiple monitors (detected via `ExtendedDesktopSize (-308)` screen descriptors or `OrchardStream` `DisplayConfig`), display a **Monitor Switcher Bar** in the header (`[All Displays] [Display 1: 2560×1440] [Display 2: 1920×1080]`).
- Selecting a single display crops/requests only that monitor's coordinates and scales it to fill the viewport, or clicking **"Open Display 2 in New Window"** opens the second remote monitor in a separate local window!

### 3.4 Real-Time Performance & Network Telemetry Overlay ("Stats for Nerds")
Add a toggleable telemetry HUD (`Ctrl + Shift + I` or toolbar icon) in the corner of the viewport displaying live metrics:
- **Transport & Codec**: `OrchardStream (QUIC / HEVC 4:4:4 + Zstd)` or `RFB 3.889 (ZRLE)`
- **Resolution & Scale**: `2560×1440 → 1920×1080 (Lanczos3 + CAS)`
- **Frame Rate & Pacing**: `60.0 FPS • Frame time: 1.4 ms (Decode) / 0.3 ms (GPU)`
- **Network Health**: `RTT: 0.8 ms • Bitrate: 14.2 Mbps • Packet Loss: 0.0%`

### 3.5 Drag-and-Drop Bidirectional File Transfer & Clipboard Rich Media
- **Drag-and-Drop File Transfer**:
  - Listen for Tauri's native `tauri://drag-drop` window event over the viewport.
  - When the user drags files or folders from Windows Explorer onto the remote viewport:
    - On `OrchardStream` peers: Stream files over QUIC Stream 2 with a live transfer progress toast (`MB/s`, ETA, Cancel button) directly into the remote machine's `Downloads/OrchardPane` folder (or current Finder/Explorer directory).
    - On agentless macOS Screen Sharing peers: Offer optional 1-click SFTP/SCP upload using the exact same macOS username & password already authenticated via Apple Remote Desktop (Security Type 30)!
- **Rich Clipboard (Text + Images)**:
  - Extend clipboard synchronization to support PNG screenshots (`⌘+⌃+⇧+4` on Mac or `Win+Shift+S` on Windows) in addition to UTF-8 text when connected via OrchardStream.

### 3.6 Low-Latency System Audio Streaming (`cpal` + `opus`)
- When hosting via OrchardStream (Task 07/08), capture system loopback audio (`WASAPI Loopback` on Windows, `ScreenCaptureKit` audio on macOS) via `cpal`, encode with `opus` (`48kHz` stereo, `10ms` frame size), and play back on the viewer with a mute/volume slider in the header toolbar.

### 3.7 Edge Portal Visual Feedback & Hold Threshold Fix (`MacViewport.tsx` L81–84)
- **Current Bug in Edge Portal**: In [`ui/src/components/MacViewport.tsx`](../../../ui/src/components/MacViewport.tsx) (L81–84):
  ```tsx
  if (onEdgePortalTrigger) {
    if (x <= 1) onEdgePortalTrigger("left");
    else if (x >= width - 2) onEdgePortalTrigger("right");
  }
  ```
  Currently, touching `x <= 1` or `x >= width - 2` for even **1 millisecond** immediately switches to the next machine—making it impossible to click the macOS Apple menu (`x = 0, y = 0`) or scrollbar on the right edge (`x = width - 1`) when Edge Portal is enabled!
- **Fix**:
  - Require the cursor to dwell against the left/right edge (`x <= 1` or `x >= width - 2`) continuously for `150ms` (ignoring the top 32px menu bar and bottom 64px Dock corners) before triggering the switch, while rendering a smooth animated blue edge-glow progress bar (`0% -> 100%` over `150ms`) along the screen border!

---

## 4. Component Refactoring Plan (`ui/src/`)

Reorganize `ui/src/` from a 3-file prototype into a modular, maintainable frontend architecture:

```text
ui/src/
├── main.tsx
├── App.tsx
├── styles/
│   └── design-system.css         # CSS variables, glassmorphism tokens, animations, responsive grid
├── types/
│   └── ipc.ts                    # Strict TypeScript contracts matching Rust serde structs
├── state/
│   └── useStudioStore.ts         # Centralized peer, layout, host-mode, and telemetry state
├── components/
│   ├── Sidebar/
│   │   ├── PeerSidebar.tsx       # Saved & discovered peer cards with live 2fps thumbnails
│   │   ├── PeerCard.tsx          # OS badge, RTT pill, quick actions, edit/delete menu
│   │   └── HostModeCard.tsx      # "Share This PC" controls, PIN display, active guest list
│   ├── Header/
│   │   ├── StudioToolbar.tsx     # Context-aware OS shortcuts, layout switcher, monitor picker
│   │   └── FloatingHud.tsx       # Auto-hiding fullscreen HUD pill
│   ├── Viewport/
│   │   ├── WorkspaceGrid.tsx     # 1x1 Single, 1x2 Split, and 2x2 Quad Matrix layout manager
│   │   ├── RemoteViewport.tsx    # WebGPU / Canvas2D renderer, input capture, Edge Portal timer
│   │   ├── TelemetryOverlay.tsx  # Live FPS, RTT, Mbps, Codec, Decode ms overlay
│   │   └── FileDropOverlay.tsx   # Drag-and-drop file transfer progress UI
│   └── Modals/
│       ├── ConnectModal.tsx      # OS-agnostic connection & keychain modal
│       └── CommandPalette.tsx    # Ctrl+K quick switcher & action palette
└── shaders/
    └── retina_lanczos.wgsl       # Lanczos3 + CAS WebGPU shader
```

---

## 5. Verification & Acceptance Criteria
- [ ] Users can switch seamlessly between **Single (`1×1`)**, **Split (`1×2`)**, and **Quad Matrix (`2×2`)** views in the toolbar.
- [ ] Background connected peers display live 2fps thumbnail previews in the sidebar.
- [ ] Fullscreen mode (`F11`) hides all chrome and reveals the auto-hiding Floating HUD when hovering near the top edge.
- [ ] Edge Portal requires a `150ms` edge dwell with a visual glow indicator and ignores the top-left Apple menu / top-right window close corners.
- [ ] Telemetry overlay (`Ctrl+Shift+I`) accurately displays live FPS, RTT, bitrate, codec, and resolution.
