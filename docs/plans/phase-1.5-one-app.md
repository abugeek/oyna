# Phase 1.5 — one app per platform (host + view)

Status: **shipped as pilot 0.3.4 on 2026-11-04.** One install per desktop
platform; each app both shares its own screen and views/controls another
computer.

## Target

One install per platform. Each app can both **share its own screen** and
**view/control another computer**, with the same identity, trust store,
pairing and session code as before. No per-role downloads.

| | Share this Mac/PC | View another computer | Notes |
|---|---|---|---|
| macOS (`Oyna`) | yes (existing menu-bar host) | yes — **Devices…** window | one Keychain identity for both roles |
| Windows (`Oyna`) | yes — **Share this PC** panel | yes (existing viewer) | one DPAPI identity for both roles |
| iOS | never (platform limitation, documented) | Phase 2 | — |
| Android | Phase 2 | Phase 2 | — |

The Rust split stayed right: `oyna-host-engine` (host), `oyna-viewer`
(viewer), `oyna-device` (identity/trust/TLS) and `oyna-pairing` are shared.
Only the two shells and their FFI seams changed.

## What shipped

### Windows: share this PC

- `crates/windows-host` runs with a caller-supplied observer, and
  `oyna-win-ffi` **ABI 4** exposes `oyna_host_start/stop/status/allow_pairing/
  close_pairing/trusted/error`.
- The WinUI window has a **Share this PC** panel: start/stop, port, viewers,
  trusted devices, **Allow a new device…**, and the existing system consent
  dialogs. Discovery and the viewer keep working while hosting.
- Capture defaults to **Windows Graphics Capture** in a worker process:
  DXGI Desktop Duplication returned a black desktop on this rig (RTX 5070,
  driver 621.01) while WGC returned the real one. The package ships
  `oyna-win-host.exe` beside the app for the worker.
- Both roles use `%LOCALAPPDATA%\OynaData\device`, outside the Velopack
  install root, so an update cannot wipe the identity or the trust store.

### macOS: view another computer

- `crates/host-ffi` now also wraps `oyna-viewer`: `RemoteSession`,
  `ViewerEvents`, pairing (`ViewerPairing`), discovery (`discover_hosts`) and
  session metrics. The host and viewer share one `DeviceRuntime`, so a device
  paired in either role is seen by the other and the trust file has one writer.
- The menu bar has **Devices…**: mDNS list, address fallback, Pair/Connect,
  the six digits and four emblems, and a session window.
- The session window decodes HEVC/H.264 with `VTDecompressionSession` and
  presents each picture as a `CGImage` in the view's layer, and forwards
  pointer, wheel and keyboard (X11 keysyms).
- The viewer's identity is the host's identity (same Keychain item and
  directory), so **a pairing made in one direction lets the other direction
  connect** without another code comparison.

### Verification on the rig

- Mac viewer → Windows host 0.3.4: authenticated as the paired device;
  2560×1440 HEVC at 60 fps over TLS + OYN2/UDP presented in the session
  window; a remote click closed Task Manager on the PC, so input injection
  was exercised.
- Windows viewer → Mac host has been the pilot path all along and still works.
- Both directions can run at once; the Windows app keeps discovery and the
  viewer available while sharing.
- `cargo test -p oyna-core` (106) and the FFI header/layout tests (15) pass.
- The 0.3.2 installers keep the identity (`%LOCALAPPDATA%\OynaData\device`
  timestamps unchanged across the 0.3.0 → 0.3.1 install).

### Residuals carried to the pilot / later

- **Mac viewer audio is wired:** the FFI decodes the host's Opus to PCM and
  AVFoundation plays it (48 kHz stereo), verified from the Windows host at
  ~100 packets/s.
- **File drop between platforms is wired both ways:** the Windows viewer sends
  files to `~/Downloads/Oyna` on macOS with quarantine, and the Mac viewer
  sends files to `%USERPROFILE%\Downloads\Oyna` on Windows with the Mark of the
  Web; the WinUI shell displays a received-files notification (oyna-win-ffi ABI 5).
- **AV1 in the Mac viewer is wired:** VideoToolbox decodes AV1 OBU temporal units
  via an `av1C` record extracted from the keyframe sequence header, matching
  HEVC and H.264.
- **Windows Hello only when a set of records actually changes**: a first-user
  Mac + PC store has nothing to introduce, so connecting asks nothing (covered
  by a test). The rig store also carries old revocations, so its first send
  asked once; the fingerprint is now persisted with the trust file, and a
  restart + reconnect at 18:10 completed with no prompt.
- The Mac app is still named **Oyna** even though it now views too; a
  rename would touch the bundle, Keychain, launchd and permission grants, so it
  is a separate packaging change.
- Public release still needs signing/notarization, an update feed and a
  download page.

## Original risks, resolved

| Risk | Outcome |
|---|---|
| Windows capture goes black in the WinUI process | WGC in a worker process; DXGI is the fallback |
| Two roles fight for one trust store | one `DeviceRuntime` per directory; host and viewer share it |
| Identity lost on update | identity moved to `OynaData`, outside the install root |
| Mac viewer needs a second TLS/trust path | reuses `oyna-device` and the host's keystore |
| Scope blows past the week | both halves shipped in one batch; Mac file drop deferred |
