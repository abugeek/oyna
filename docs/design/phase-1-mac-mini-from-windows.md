# Phase 1: the Mac mini from Windows

Status: **decisions D1–D6 approved by the owner on 2026-10-31** (see the
checklist at the end); the plans are ready for review before coding starts. Plans:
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
  `OYI2` preamble). OYN1 is still parsed in Swift (`Protocol.swift`). Prompts use
  `readLine` (`CoreListener.swift:308`) and `osascript` (`Server.swift:253`).
  There is **no** menu-bar app, `SMAppService`, launchd plist, login-window
  helper or virtual display anywhere in the repository.
- **Windows viewer:** only inside Tauri. The OYN1/OYN2 session engine is
  `src-tauri/src/stream_client.rs` (2,678 lines, bound to `tauri::ipc::Channel`).
  A D3D11 + Media Foundation presenter with a C ABI already exists in
  `src-tauri/native-video-windows/OynaNativeVideoWindows.cpp` (flip-model
  swap chain on a popup HWND). Audio is decoded by WebCodecs in the webview
  (`ui/src/lib/opusAudio.ts`). There is no WinUI 3 project and no C# bindings.
- **Protocol duplication:** OYN1 constants and codecs live in
  `crates/windows-host/src/protocol.rs`, `src-tauri/src/stream_client.rs`,
  `macos-host/.../Protocol.swift`, `apple-client-core/.../OYN1Packet.swift` and
  `android-client/.../StreamClient.kt`.
- **Compatibility hazard:** the Swift host drops the connection on any packet
  type it does not know (`PacketHeader.parse` returns nil for an unknown type,
  `Protocol.swift:195`; `Server.swift:784`). New packet types must be gated by
  capabilities.
- **Ctrl/Cmd:** `crates/mac-input-bridge` already has `swap_ctrl_and_cmd`.
- **Clipboard:** UTF-8 text only, 64 KB (`CLIPBOARD_LIMIT`), on request.
- **File transfer:** none on the wire. `FileChunk` in `crates/oyna-stream`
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
a built-in VNC client · FileVault pre-boot unlock · new features in the Swift
host (it is frozen and retired at parity) · retiring Tauri (it stays until WinUI reaches parity) ·
the Oyna rename · store builds.

## Decisions

**D1. Mac host structure: one Rust host engine, Swift only for the menu bar.**
Approved: move the host to Rust *before* building on it, all the way down. A new
`crates/host` engine owns listening, device TLS, sessions, OYN1/OYN2, consent,
ABR, files, viewport and LTR, and is **shared by the Mac and Windows hosts**
(the Windows host already captures and encodes in Rust). Platform backends sit
behind traits: `crates/host-macos` calls ScreenCaptureKit, VideoToolbox,
CoreMedia, CoreGraphics events, NSPasteboard, Keychain and dns-sd directly
through the `objc2` bindings; `crates/windows-host` becomes the Windows backend.
SwiftUI is only the menu-bar UI, talking to the engine through UniFFI
(`crates/host-ffi`). Why: the hardware does the heavy work either way, so the
gain is not raw speed but fewer copies (encoded `CMBlockBuffer` bytes go
straight to the packetizer), one threading model and real-time budget, no Swift
runtime on the hot path, and one engine to fix for both desktop hosts. Cost:
the longest path in Phase 1 (plan 09, spike S5).
- **Interim:** a thin SwiftUI menu-bar wrapper around today's Swift host
  (plan 01) for daily use while the engine is built; the app then swaps to the
  Rust engine and the Swift host (`macos-host/Sources/OynaHost`) is
  deleted after it matches on the rig.
- The Swift host is frozen meanwhile: bug fixes only. New wire features
  (files, viewport, LTR, refinement) are built **only** in the Rust engine.
- Exceptions on other platforms stay native by necessity: Android capture
  (Kotlin `MediaProjection`) and the iOS broadcast extension (Swift).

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
  it and show it under the same Mac (rotating `rid`, plan 14).
- Not automated: enabling Screen Sharing, TCC grants, the Login Items approval,
  FileVault pre-boot unlock, `fdesetup authrestart`. Setup explains each.
- **Phase 1 is blocked on this (owner decision).** If S2 fails with one
  binary, try a separate helper binary with its own grants, then other
  supported launchd/TCC arrangements; never MDM profiles or disabling SIP.
  Phase 1 does not close until login-window access works; if every approach
  fails, the findings go back to the owner.

**D3. WinUI 3 interop.** C# (.NET 8+, Windows App SDK) for UI only. A new
Tauri-free `crates/viewer` holds the session engine moved out of
`stream_client.rs`. `crates/viewer-ffi` (`oyna_viewer.dll`) exposes it to
C# through UniFFI (`uniffi-bindgen-cs`). **Video and audio never enter C#:** the
Rust session pushes access units to the existing C++ presenter, moved into
`crates/win-presenter`, which gains a composition swap chain. C# gets one
`IDXGISwapChain1*` and calls `ISwapChainPanelNative::SetSwapChain`. Rust plays
audio through WASAPI. Input goes from C# to Rust through UniFFI, with a C ABI
fast path only if measurement needs it. No C++/WinRT. Installer and updater:
**Velopack** (approved); MSIX later for the Store. The Windows host sidecar
(`oyna-win-host.exe`) ships beside the app unchanged. WinUI has **its
own device identity** (owner decision) in `%LOCALAPPDATA%\Oyna\device`,
separate from Tauri's, so both apps can run at once; WinUI is paired again
with the Mac and phones. Tauri keeps working and is retired only after the parity checklist
in plan 08.

**D4. Virtual display.** There is no public macOS API that creates a display.
`CGVirtualDisplay` is private CoreGraphics SPI (used by DeskPad, BetterDisplay);
DriverKit has no display-driver family; ScreenCaptureKit only captures. Use it
behind a flag in the Developer ID host only (the Mac App Store build is a viewer
anyway). Approved by the owner. **S1 gate:** create/resize/destroy 50 times without a leak, resize ≤ 1 s,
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

**D6. File drop.** A versioned addition to OYN1 on the TLS control connection:
packet types 20–25 (offer, reply, data, credit, cancel, done), sent only when
the host advertises `"files": {"version": 1, ...}` in its capabilities JSON.
The sans-IO state machine and all file I/O are in Rust. Only for mutually
authenticated device sessions with the `files` permission, and for one-off
visitors allowed control with a prompt on the Mac for every transfer; never for
legacy sessions. 16 KiB chunks, a 1 MiB credit window, input always written
first, cancellation from either side, size and free-space limits,
basename-only names with strict validation, `O_NOFOLLOW` partial files renamed on
completion, quarantine attribute set, never opened. Destination
`~/Downloads/Oyna/`; limits 4 GiB per file, 16 GiB and 256 files per
transfer; own devices get a banner with Cancel, no prompt (approved). OYN2 and
existing types are untouched.

**D9. Beyond the frame path (owner decision).** Plans 10–12 add the proven
techniques the code lacks today (input is TCP-only, the cursor is drawn into
the video, Windows drops our Wi-Fi priority marking, frames cannot leave before
they are fully encoded because the OYN2 header carries whole-frame size and
checksum) and four frontier ideas with go/no-go gates. New OYN2 types 11–16 and
OYN1 types 27–28 are capability-gated.

**D8. Media path (owner decision).** Every capture, encode, decode and
present path follows [gpu-media-path.md](gpu-media-path.md): pixels never leave
the GPU, no GPU copies outside a short exception register, hardware codecs at
the lowest public level per platform and GPU vendor, the bitstream written once
per side (plus D3D11VA's mandatory copy), and each frame presented the moment
it is decoded. Today's violations (Windows host readback, per-frame CPU waits
and copies, the capture worker process, the Mac host's proxy and staging
copies) are fixed in plan 09 M2 and M8–M9; Phase 1 does not close with a
counter above target.

**D7. Sequence.** The interim menu-bar wrapper goes first: today's Tauri
viewer already streams from the Mac, so a host that starts with the Mac is the
first daily-use win. In parallel, `crates/protocol` and the viewer extraction
unblock WinUI, and spike S5 proves the Rust capture → encode path. The Rust
host engine (09) is then the spine: virtual display, file receive, refinement
and LTR land on it, not on the Swift host. Everything new is behind flags.

## Milestones

The order of work is the stage table in
[../plans/phase-1/00-overview.md](../plans/phase-1/00-overview.md): baseline,
spikes and probes, interim Mac app, shared protocol, Rust host engine, native
WinUI viewer, remaining Windows host work, features (plans 05, 06, 07, 10, 11),
login-window helper, frontier prototypes (plan 12), security throughout
(plan 13), and the close (plan 08).

## Risks

- Private `CGVirtualDisplay` breaks in a macOS update → flag-gated, fallback mode switch.
- TCC grants do not apply at the login window → escalation ladder in plan 02;
  Phase 1 waits (owner decision).
- Rust ↔ Apple framework bindings (`objc2-screen-capture-kit`,
  `objc2-video-toolbox`) are incomplete or lag the SDK → spike S5; hand-write
  the missing declarations in `crates/host-macos`.
- Moving the Windows host onto `crates/host` regresses it → behaviour-neutral
  steps with the Phase 0 verification flows as the regression list.
- `uniffi-bindgen-cs` lags UniFFI 0.32 or fails Native AOT → spike S3; fallback
  is a hand-written C ABI for the small control surface.
- Extracting `stream_client.rs` regresses Tauri → move in three behaviour-neutral
  commits with golden tests; Tauri stays the reference viewer.
- TCP head-of-line blocking: a file blocks input → chunk cap, priority writer, pacing.
- VideoToolbox LTR may be H.264-only on the M4 → spike S4; HEVC falls back to a
  small paced IDR.

## Approval checklist

Answered by the owner on 2026-10-31:

- [x] D1 all-Rust host engine shared by Mac and Windows; SwiftUI menu bar only;
      interim wrapper around the Swift host for daily use.
- [x] D2 login-window access blocks Phase 1 (no "stay signed in" fallback).
- [x] D4 private `CGVirtualDisplay` behind a flag, Developer ID only.
- [x] Windows installer/updater: Velopack.
- [x] D6 destination `~/Downloads/Oyna/`, limits as above, no per-transfer prompt.
- [x] Mac auto-update: decide at the end of the phase.
- [x] D2 separate helper identity on port 5902, shown under the same Mac.
- [x] D3 WinUI gets its own device identity (not shared with Tauri).
- [x] D5 "sharp" = SSIM ≥ 0.98 on a text crop vs the host frame.
- [x] Plan 09: port the Mac encoder settings exactly, fix them after parity.
- [x] Minor questions: app `Oyna Host` / `dev.oyna.hostapp`;
      start with the Mac after first pairing; guide names no VNC viewer and no
      dummy plug; newest supported LTS .NET; desk mode drops late frames;
      mirror and extend both supported (mirror default, live switch); one-off
      visitors may send files after a per-transfer prompt; codec default from
      measurements; compare with Screen Sharing, Parsec and RustDesk; owner signs off.

- [x] Lowest-level media paths everywhere (2026-10-31): Windows viewer decodes
      with D3D11VA directly (plan 04, Media Foundation as fallback); Windows
      host uses AMF and oneVPL directly for AMD/Intel (plan 09 M8); Android
      moves encode/decode/protocol to Rust via the NDK after Phase 1
      (`architecture.md`).

- [x] Proven low-latency techniques added to Phase 1 (2026-10-31): input over
      UDP with redundancy and a local hardware cursor, Wi-Fi/network tuning
      (plan 10); slice pipelining, zero-copy present, VRR, dirty-rect and
      text-aware encoder hints, one-frame size cap, 4:4:4, refresh matching
      (plan 11).
- [x] Frontier research is **Phase 1 scope** (plan 12): scroll/drag
      reprojection, beam racing with phase lock, GPU-only lossless text layer,
      motion-only super-resolution, each with a measured go/no-go gate; a failed
      gate goes back to the owner.
- [x] Windows virtual display (IddCx driver, EV certificate) is Phase 2.

- [x] Security (plan 13): no plaintext sessions anywhere; privilege-separated
      login-window helper; risky-type warning for visitor files; Windows code
      signing and signed updates in Phase 1; external audit before the first
      public release.
- [x] Testing (plan 08): no new CI jobs; local checks per commit; a nightly
      self-hosted rig run with hardware tests, a hard 5% performance gate,
      fuzzing and `cargo-deny`; compatibility checked manually before each release.

- [x] Frontier patents: R1 and R2 keep prototyping; a patent lawyer's
      freedom-to-operate review happens before either leaves its flag.
- [x] Media-path exception register gains the R3 tile-buffer read and the R4
      upscale pass.

- [x] Privacy (plan 14): anonymous rotating mDNS advertising resolvable by
      trusted devices; ask before syncing clipboard items marked sensitive;
      private, capped, minimal logs; stale credentials deleted and "Forget
      everything" in every app; rig data redacted (committed logs redacted
      2026-10-31); git-history scrub decided before going public.

- [x] Accessibility in Phase 1 for the new apps (plan 15); languages before
      the public release, with all strings in resource files now.
- [x] Keyboard: physical keys plus automatic Mac layout sync, "type
      characters" mode as fallback (plan 06).
- [x] One native window per host display over one connection (plan 16);
      several virtual displays later.
- [x] Wake-on-LAN in Phase 1 (plan 17).
- [x] Minimums: Windows 10 22H2 and 11; macOS 14 Sonoma.
- [x] Rig steps run by the owner from one-command scripts per machine (plan 08).

- [x] Fast resume after network drops (TLS resumption + resume token, picture
      back ≤ 300 ms); take over from another own device; Mac speakers muted
      while audio streams (plan 18).
- [x] Stable and beta channels, previous version kept for one-click and
      automatic rollback, versions shown with a 12-month warning (plan 19).

- [x] sRGB end to end in Phase 1; P3/HDR in Phase 3.
- [x] Local input on the Mac wins over remote input; optional privacy curtain (plan 20).
- [x] Automated review on every milestone; the owner reviews protocol, TLS/trust,
      privileged code, file handling and the security/privacy rules.

Nothing is open. New questions found during implementation go to the owner.
