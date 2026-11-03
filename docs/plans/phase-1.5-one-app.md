# Phase 1.5 — one app per platform (host + view)

Status: **in progress**. Owner decision on 2026-11-03: unify both desktop
platforms before the daily-use week starts. The week is paused until 0.3.0.

## Target

One install per platform. Each app can both **share its own screen** and
**view/control another computer**, with the same identity, trust store,
pairing and session code as today. No per-role downloads.

| | Share this Mac/PC | View another computer | Notes |
|---|---|---|---|
| macOS (`Oyna`) | yes (existing menu-bar host) | **new** Devices/Connect window | one Keychain identity for both roles |
| Windows (`Oyna`) | **new** Share section in WinUI | yes (existing viewer) | one DPAPI identity for both roles |
| iOS | never (platform limitation, documented) | Phase 2 | — |
| Android | Phase 2 | Phase 2 | — |

The Rust split is already right: `oyna-host-engine` (host), `oyna-viewer`
(viewer), `oyna-device` (identity/trust/TLS) and `oyna-pairing` are shared.
The role split exists only in the two shells and their FFI seams.

## What exists today

| Seam | macOS | Windows |
|---|---|---|
| Host engine | `crates/host-ffi` (UniFFI) → `oyna-host-engine` + `oyna-host-macos` | `crates/windows-host` (`oyna-windows-host`), in-process from `src-tauri/src/host.rs` only |
| Viewer engine | **none packaged**; `macos-client/` spike uses `oyna-core-ffi` TLS + hand-rolled OYN1 | `crates/oyna-win-ffi` (C ABI v3) → `oyna-viewer` |
| Shell | SwiftUI menu bar, host-only | WinUI 3, viewer-only |
| Identity | login Keychain via `oyna-host-macos::keystore` | DPAPI via `oyna-device::open_windows` |

## Slices (each one shippable and testable on the rig)

### M1 — Windows: Share this PC

1. `crates/windows-host`: run with an observer chosen by the caller and expose
   live host state (viewer count, last event) so a shell can render it.
2. `crates/oyna-win-ffi` **ABI 4**: `oyna_host_start/stop/status/answer_pairing/
   allow_pairing/trusted_devices/free` around the engine. The engine keeps
   using the system consent/pairing dialogs (already implemented in
   `windows-host/src/consent.rs`), so no new prompt UI is required.
3. WinUI: a **Share this PC** section on the main window (start/stop, this PC's
   name, port, viewers, trusted devices, "Allow a new device…", and a
   diagnostics line). Discovery keeps running while sharing so the same app can
   connect out at the same time.
4. Verify on the rig: Windows shares → Mac host's viewer (the Tauri app during
   M1, the new Mac viewer after M2) connects, pairs, controls, stops.

### M2 — macOS: view another computer

1. New `crates/viewer-ffi` (UniFFI, macOS-only): `ViewerSession` over
   `oyna-viewer`, sink callbacks (info/video/audio/clipboard/notice/resume/
   closed), input/clipboard/files/bitrate/keyframe, `_oyna._tcp` discovery, and
   viewer-side pairing using the same `oyna-device` runtime as the host
   (`oyna-host-macos::keystore::open_runtime`) so both roles share one identity.
2. Mac app: **Devices…** in the menu bar opens a window with discovered hosts,
   direct address, Pair/Connect, and the trust list; connecting opens a session
   window that presents VideoToolbox/`AVSampleBufferDisplayLayer`, forwards
   mouse/keyboard, plays Opus audio, and accepts file drops.
3. Verify: Mac app → Windows host (M1) and Mac app → Mac host (existing).

### M3 — parity, packaging, cross-test

- Both apps expose both roles without a restart; menus/status say which role is
  active and which viewers are connected.
- Cross-test matrix: Mac→PC, PC→Mac, Mac→Mac, PC→PC; pause/resume/stop,
  disconnect/reconnect, revoke, restart.
- Version 0.3.0 (one `VERSION`), rebuild `OynaHost-0.3.0.dmg`/`Oyna-0.3.0`
  installers into `dist/pilot`, update `docs/first-users.md`, and only then
  start the week.

## Constraints carried forward

- No signing/notarization/update feed in the pilot (owner decision); installers
  stay unsigned with documented bypasses.
- No `unsafe` outside FFI crates; strict typed IPC rules do not apply to these
  native shells, but logging and string handling match the existing code.
- Every platform keeps one identity across both roles; pairing survives
  upgrades.
- The macOS Keychain identity prompt is password-based on this Mac mini (no
  Touch ID); avoid prompting during normal startup.
- Tests: the existing loopback viewer/host tests stay green; new FFI code gets
  layout/pin tests and a manual rig check per slice.

## Risks

| Risk | Mitigation |
|---|---|
| Windows host FFI adds NVENC/WGC dependencies to the WinUI DLL | gate behind `cfg(windows)`; the viewer DLL already ships beside the app; build/test on the PC before packaging |
| Two roles in one process fight for capture (host captures the viewer window) | exclude the viewer/session window from capture where the backend allows; document the loopback case |
| Mac viewer needs a second TLS/trust path | reuse `oyna-device` and the host's keystore directory; no new wire code |
| Scope blows past the week | M1 and M2 are independent; if one slips, the other still ships and the pair remains usable in the existing direction |
