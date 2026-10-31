# Phase 1: the Mac mini from Windows

Status: **proposal, awaiting approval (2026-10-31).** No Phase 1 code is written
until the checklist at the end is signed off. Plans:
[../plans/phase-1/00-overview.md](../plans/phase-1/00-overview.md). Context:
[../vision.md](../vision.md), [../architecture.md](../architecture.md),
[../roadmap.md](../roadmap.md), [phase-0-core-and-trust.md](phase-0-core-and-trust.md).

## Goal

A headless Mac mini that starts with the Mac, sits in the menu bar, and gives a
Windows PC a session that looks native: its own window, a picture sized to that
window, Ctrl behaving like Cmd, clipboard and file drop, and sharp text when the
screen is still. The Windows viewer is the primary client; the Mac is the
primary host.

## What exists (verified in code)

- **Mac host:** Swift CLI `macos-host/` (`main.swift` flag parser, `RunLoop.main.run()`
  at line 640). TLS, pairing and trust come from the Rust core through UniFFI
  (`CoreListener.swift` terminates TLS and proxies to a loopback backend with the
  `OPI2` preamble). OPV1 is still parsed in Swift (`Protocol.swift`). Prompts use
  `readLine` (`CoreListener.swift:308`) and `osascript` (`Server.swift:253`).
  There is **no** menu-bar app, `SMAppService`, launchd plist, login-window
  helper or virtual display anywhere in the repository.
- **Windows viewer:** only inside Tauri. The OPV1/OPV2 session engine is
  `src-tauri/src/stream_client.rs` (2,678 lines, bound to `tauri::ipc::Channel`).
  A D3D11 + Media Foundation presenter with a C ABI already exists in
  `src-tauri/native-video-windows/OrchardNativeVideoWindows.cpp` (flip-model
  swap chain on a popup HWND). Audio is decoded by WebCodecs in the webview
  (`ui/src/lib/opusAudio.ts`). There is no WinUI 3 project and no C# bindings.
- **Protocol duplication:** OPV1 constants and codecs live in
  `crates/windows-host/src/protocol.rs`, `src-tauri/src/stream_client.rs`,
  `macos-host/.../Protocol.swift`, `apple-client-core/.../OPV1Packet.swift` and
  `android-client/.../StreamClient.kt`.
- **Compatibility hazard:** the Swift host drops the connection on any packet
  type it does not know (`PacketHeader.parse` returns nil for an unknown type,
  `Protocol.swift:195`; `Server.swift:784`). New packet types must be gated by
  capabilities.
- **Ctrl/Cmd:** `crates/mac-input-bridge` already has `swap_ctrl_and_cmd`.
- **Clipboard:** UTF-8 text only, 64 KB (`CLIPBOARD_LIMIT`), on request.
- **File transfer:** none on the wire. `FileChunk` in `crates/orchard-stream`
  is unused by any shipping path.
- **Encoder:** the Mac sets `AllowTemporalCompression = false`
  (`Encoder.swift:225`), which by Apple's definition means **key frames only**.
  This must be measured first; it would explain heavy still-screen traffic. The
  Windows host forces an IDR every 2 s (`capture.rs:931`). There is no
  intra-refresh, LTR or still-screen refinement anywhere.
- **Headless setup:** no RFB/VNC client exists in this tree.

## Scope

Mac menu-bar host + start at login · login-window helper · headless first setup
through macOS Screen Sharing · WinUI 3 app (tray, a native window per session,
D3D11 renderer, native audio) · virtual display that follows the window ·
Ctrl/Cmd mapping · clipboard sync · Explorer file drop to the Mac · sharp text
when still · loss recovery without full key frames.

## Non-goals

QUIC (Phase 2 measures it first) · classroom casting and Room mode changes ·
game mode, 120 fps tuning, controllers and rumble · relay and Linux · HDR ·
handoff · Mac→Windows file drag-out and folder transfer · resumable transfers ·
a built-in VNC client · FileVault pre-boot unlock · moving the Mac host's capture
or encode into Rust · retiring Tauri (it stays until WinUI reaches parity) ·
the Oyna rename · store builds.

## Decisions

**D1. Mac host structure: wrap now, with a hard migration boundary.**
Split the Swift package into an `OrchardHostKit` library plus the existing CLI,
and build a SwiftUI `MenuBarExtra` app that runs the kit in-process. Moving all
host protocol code to Rust first would delay the most useful slice by weeks and
would touch working capture/encode code. The boundary that stops new drift:
- Rust already owns TLS, pairing, trust and OPV2; that stays.
- **Every new wire feature in Phase 1 (file transfer, viewport, LTR acks) is
  encoded, parsed and handled in Rust** (`crates/protocol`, exposed to Swift
  through `crates/core-ffi`). Swift only forwards the packet bytes.
- Existing Swift packet handling (`Protocol.swift`, `Server.swift` read loop) is
  frozen: bug fixes only, no new message types.
- Exit (Phase 2 stabilization): a Rust session engine replaces the Swift read
  loop; Swift keeps capture, encode, input and UI behind a C ABI.

**D2. Start at login and the login window.**
- The menu-bar app registers itself with `SMAppService.mainApp` (user login item).
- The login-window helper is **the same signed app binary** started with
  `--login-window` by a LaunchAgent in `/Library/LaunchAgents` with
  `LimitLoadToSessionType = LoginWindow`. Using one binary means the Screen
  Recording and Accessibility grants (one code requirement) also apply to the
  helper. That this holds at the login window is the **S2 go/no-go**.
- `SMAppService.agent` is expected to load only into the user's Aqua session
  (S2 confirms), so the plist is
  installed by a small on-demand root daemon registered with
  `SMAppService.daemon` (XPC, checks the caller's code signature). One approval
  in System Settings > Login Items.
- The helper has **its own device identity**, stored root-only. The user-session
  host pairs with it over loopback when the person enables it, then introduces
  it to the group using Phase 0 records. It listens on 5902; viewers fall back to
  it and show it under the same Mac (mDNS TXT `mid`).
- Not automated: enabling Screen Sharing, TCC grants, the Login Items approval,
  FileVault pre-boot unlock, `fdesetup authrestart`. Setup explains each.
- If S2 fails, Phase 1 ships without the helper and documents "keep the Mac
  signed in, screen locked"; the user-session host already handles the lock screen.

**D3. WinUI 3 interop.** C# (.NET 8+, Windows App SDK) for UI only. A new
Tauri-free `crates/viewer` holds the session engine moved out of
`stream_client.rs`. `crates/viewer-ffi` (`orchardpane_viewer.dll`) exposes it to
C# through UniFFI (`uniffi-bindgen-cs`). **Video and audio never enter C#:** the
Rust session pushes access units to the existing C++ presenter, moved into
`crates/win-presenter`, which gains a composition swap chain. C# gets one
`IDXGISwapChain1*` and calls `ISwapChainPanelNative::SetSwapChain`. Rust plays
audio through WASAPI. Input goes from C# to Rust through UniFFI, with a C ABI
fast path only if measurement needs it. No C++/WinRT. The Windows host sidecar
(`orchardpane-win-host.exe`) ships beside the app unchanged. Tauri and WinUI
share one device identity under the existing app data directory, guarded by a
store lock. Tauri keeps working and is retired only after the parity checklist
in plan 08.

**D4. Virtual display.** There is no public macOS API that creates a display.
`CGVirtualDisplay` is private CoreGraphics SPI (used by DeskPad, BetterDisplay);
DriverKit has no display-driver family; ScreenCaptureKit only captures. Use it
behind a flag in the Developer ID host only (the Mac App Store build is a viewer
anyway). **S1 gate:** create/resize/destroy 50 times without a leak, resize ≤ 1 s,
captured by ScreenCaptureKit, input lands correctly, survives sleep/wake on
macOS 27.x / M4. The login window is a stretch goal. **Fallback that still ships
Phase 1:** switch a real or dummy-plug display to the nearest mode
(`CGConfigureDisplayWithDisplayMode`, already used in `DisplayMode.swift`) and
scale in the viewer.

**D5. Sharp text and recovery.** First measure and, if confirmed, fix the
key-frames-only Mac encoder. Then: still-screen detection from
ScreenCaptureKit's `.idle` frames, one high-quality refinement frame of the
cached image 150 ms after the last change, then silence apart from heartbeats.
Loss recovery uses VideoToolbox LTR (`EnableLTR`, acknowledged tokens,
`ForceLTRRefresh`) on the Mac, and NVENC intra-refresh plus reference
invalidation on the Windows host behind a flag. Parameter sets are repeated with
every recovery frame. Audio must go silent when silent (Opus at 192 kbps alone
breaks the < 100 kbps idle target). ABR ignores idle intervals. "Sharp within
0.5 s" is measured as text-crop SSIM ≥ 0.98 against the host frame.

**D6. File drop.** A versioned addition to OPV1 on the TLS control connection:
packet types 20–25 (offer, reply, data, credit, cancel, done), sent only when
the host advertises `"files": {"version": 1, ...}` in its capabilities JSON.
The sans-IO state machine and all file I/O are in Rust. Only for mutually
authenticated device sessions with the `files` permission; never for one-off or
legacy sessions. 16 KiB chunks, a 1 MiB credit window, input always written
first, cancellation from either side, size and free-space limits,
basename-only names with strict validation, `O_NOFOLLOW` partial files renamed on
completion, quarantine attribute set, never opened. OPV2 and existing types are
untouched.

**D7. Sequence.** The menu-bar host goes first: today's Tauri viewer already
streams from the Mac, so a host that starts with the Mac is the first daily-use
win. In parallel, the protocol and viewer extraction unblocks WinUI. Everything
new lands behind flags (see the overview).

## Milestones

1. **M-A Mac host you can leave running:** plan 01 (kit split, menu-bar app,
   start at login, prompts in UI). Used from the Tauri viewer.
2. **M-B Measured baseline and encoder fix:** plan 07 M0–M1.
3. **M-C WinUI viewer to Mac:** plans 03 + 04 (extraction, bindings, tray,
   session window, D3D11, audio).
4. **M-D Desk features:** plan 06 (Ctrl/Cmd, clipboard, file drop).
5. **M-E Headless polish:** plans 02 and 05 (each gated by its spike).
6. **M-F Sharp and resilient:** plan 07 M2–M5.
7. **Phase report and a week of daily use:** plan 08.

## Risks

- Private `CGVirtualDisplay` breaks in a macOS update → flag-gated, fallback mode switch.
- TCC grants do not apply at the login window → helper ships later; documented fallback.
- `uniffi-bindgen-cs` lags UniFFI 0.32 or fails Native AOT → spike S3; fallback
  is a hand-written C ABI for the small control surface.
- Extracting `stream_client.rs` regresses Tauri → move in three behaviour-neutral
  commits with golden tests; Tauri stays the reference viewer.
- TCP head-of-line blocking: a file blocks input → chunk cap, priority writer, pacing.
- VideoToolbox LTR may be H.264-only on the M4 → spike S4; HEVC falls back to a
  small paced IDR.

## Approval checklist

- [ ] D1 wrapper now, with the Rust-owns-new-wire-features boundary.
- [ ] D2 SMAppService main app + daemon-installed LoginWindow agent; separate
      helper identity on port 5902.
- [ ] D3 C# + UniFFI control, media fully native, shared device identity with Tauri.
- [ ] D4 private `CGVirtualDisplay` behind a flag, Developer ID only, with the S1 gate.
- [ ] D5 measure-then-fix the encoder; refinement frame; LTR / intra-refresh.
- [ ] D6 OPV1 packet types 20–25 gated by the `files` capability.
- [ ] Installer/updater choice for Windows (plan 03 Q1) and Mac (plan 01 Q2).
- [ ] Phase 1 non-goals above.
