# Oyna Multi-Platform Golden Screen & Component Gallery

This directory contains the golden screenshots captured directly from the live native builds of **Oyna** running across all four platforms: **macOS**, **Windows (WinUI 3)**, **Android**, and **iPadOS / iOS**.

---

## 1. Architecture: Single Native App per Platform

Every platform runs a single native app that functions as both broadcaster (host) and interactive viewer (client):

| Platform | Native Technology | Bundle / Package ID | Primary Roles |
| :--- | :--- | :--- | :--- |
| **macOS** | AppKit + SwiftUI | `oyna.abugeek.macos` | ScreenCaptureKit Broadcaster + Metal Viewer |
| **Windows** | WinUI 3 + Direct3D 11 | `oyna.abugeek.windows` | Desktop Duplication Broadcaster + SwapChain Viewer |
| **Android** | Kotlin + MediaCodec | `oyna.abugeek.android` | MediaProjection Broadcaster + SurfaceView Viewer |
| **iPadOS** | SwiftUI + VideoToolbox | `oyna.abugeek.ios` | Ultra-low latency Metal Touch/Trackpad Viewer |

---

## 2. macOS Platform (`macos-host/App`)

- **Welcome & Permissions Onboarding**: [`mac_welcome_setup.png`](./mac_welcome_setup.png)
  - Screen Recording & Accessibility permission checks and grant triggers.
- **Devices Discovery & Connect**: [`mac_devices_window.png`](./mac_devices_window.png)
  - Local network mDNS host list, manual address/pairing entry, and connection buttons.
- **Status Bar Menu Extra**: [`mac_status_menu.png`](./mac_status_menu.png)
  - Persistent menu bar extra showing sharing status, permissions, port, and quick actions.
- **Storage Transparency**: [`mac_what_oyna_stores.png`](./mac_what_oyna_stores.png)
  - Complete disk inspection of host identity, keystores, and reset button.
- **Trusted Devices**: [`mac_trusted_devices.png`](./mac_trusted_devices.png)
  - Management and revocation of pre-paired devices.
- **Desktop Overview**: [`mac_desktop_overview.png`](./mac_desktop_overview.png)
  - Native macOS windows running together on the desktop.

---

## 3. Windows Platform (`windows-app/Oyna.WinUI`)

- **WinUI 3 Main Window**: [`win_main_window.png`](./win_main_window.png)
  - Fluent host discovery list, pairing controls, codec selector, and expandable "Share this PC" host module.
- **Active Session Window**: [`win_session_streaming.png`](./win_session_streaming.png)
  - Direct3D 11 swap chain viewport rendering Android phone with top metrics bar.
- **Desktop Overview**: [`win_desktop_live.png`](./win_desktop_live.png)
  - Windows 11 desktop showing main control center and active stream.

---

## 4. Android Platform (`android-client`)

- **Connection Console**: [`android_console_connect.png`](./android_console_connect.png)
  - High-contrast console for manual connect, one-off guest mode, mDNS discovery, and self-hosting link.
- **Screen Sharing Host**: [`android_host_sharing.png`](./android_host_sharing.png)
  - Foreground service controller for MediaProjection broadcast and accessibility remote control.
- **Viewer Surface**: [`android_stream_viewer.png`](./android_stream_viewer.png)
  - Fullscreen hardware-decoded video surface rendering remote Mac desktop.

---

## 5. iPadOS Platform (`ios-client`)

- **Your Devices Center**: [`ipad_devices_connect.png`](./ipad_devices_connect.png)
  - Tablet navigation view with remembered hosts, nearby discovery, stream parameters, and touch settings.
- **Active Stream & HUD**: [`ipad_stream_active.png`](./ipad_stream_active.png)
  - Live 60 fps Metal stream with dynamic HUD metrics and bottom toolbar (Direct touch / Trackpad mode, virtual keyboard, clipboard sync).
