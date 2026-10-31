# 01 — macOS menu-bar host

Decision: D1 in the [design](../../design/phase-1-mac-mini-from-windows.md)
(owner-approved: all-Rust host engine; a quick menu-bar wrapper around today's
Swift host for daily use meanwhile).
Dependencies: none for Part A; plan 09 M5 for Part B. Unblocks 02.

## Goal

The Mac host becomes a signed menu-bar app that starts with the Mac, asks for
permissions with an explanation, shows pairing, access requests and who is
connected in real windows, and offers Pause and Stop.

- **Part A (interim):** the app runs today's Swift host in-process, so the Mac
  mini is usable daily from the Tauri viewer while the Rust engine is built.
- **Part B (target):** the same app UI drives the Rust engine (`crates/host-ffi`,
  plan 09); the Swift host is then deleted.

The UI is written once against a Swift `HostEngineProtocol`, so only the engine
behind it changes between Part A and Part B.

**User-visible outcome:** after one setup, the Mac mini is reachable from the
Windows PC whenever it is on and someone is signed in, with no Terminal window.

**Non-goals:** login-window access (plan 02); virtual display (05); new wire
features in the Swift host (frozen, D1); Mac App Store build; the Oyna rename;
auto-update (decided at phase end, owner decision).

## Current state (verified)

- SwiftPM package `macos-host/Package.swift`: one executable target
  `OynaHost` plus `COYN2`; links `liboyna_core_ffi.a` and
  `liboyna_transport` from `target/release`; depends on
  `../apple-client-core` (`OynaStreamCore`).
- `macos-host/build.sh` builds both Rust libraries, generates UniFFI Swift into
  `apple-client-core/Sources/OynaStreamCore/Generated` (not committed), runs
  `swift build -c release`, and optionally signs with `OYNA_CODESIGN_IDENTITY`
  and identifier `dev.oyna.host`.
- `main.swift` (640 lines): hand-rolled flag parser (`--port` 5901,
  `--device-dir`, `--pair-device`, `--pair-typed`, `--accept-pairing`,
  `--accept-one-off`, `--require-consent`, `--view-only`, `--max-viewers`,
  `--list-devices`, `--revoke-device`, `--mock-stream`, `--selftest`,
  `--encodetest`, ...), then `HostAdvertiser`, `StreamServer`, `RunLoop.main.run()`.
- `CoreListener.swift`: pairing prompt reads stdin (`askPairing`, ~line 297–320).
  `Server.swift`: `askHostUser` (line 253) runs `osascript` for one-off consent.
- `Input.swift`: `InputInjector.ensureAccessibility()`.
- Identity: `--device-dir`; Keychain wrapping key in a GUI session, mode-0600
  `wrapping.key` fallback over SSH.
- CI: `.github/workflows/macos-host.yml` runs `build.sh`, `--help`,
  `--encodetest`, `--selftest`.
- Nothing uses `NSStatusItem`, `MenuBarExtra` or `SMAppService` (repo-wide grep).

## Design

### Components

```
macos-host/
  Package.swift              Part A: OynaHostKit (library) + oyna-host (CLI)
  Sources/OynaHostKit/    Part A: current Swift host files + two seams (deleted in 09-M7)
  Sources/OynaHost/   Part A: main.swift (CLI only; deleted in 09-M7)
  App/                       XcodeGen project for "Oyna Host.app" (kept)
    project.yml
    Sources/HostApp/         SwiftUI MenuBarExtra, onboarding, prompts, banner
      Engine/HostEngineProtocol.swift   the only thing the UI talks to
      Engine/SwiftKitEngine.swift       Part A adapter over OynaHostKit
      Engine/RustEngine.swift           Part B adapter over crates/host-ffi
    Resources/Info.plist, HostApp.entitlements
```

- **`HostEngineProtocol`** (Swift): `start(config)`, `stop()`, `pause()`,
  `resume()`, `openPairingOffer()`, `trustedDevices()`, `revoke(key)`,
  `events: AsyncStream<HostEvent>`; the app supplies a `HostPrompter`
  (`confirmPairing`, `enterTypedCode`, `askOneOff`). Mirrors the `crates/host`
  traits in plan 09 so Part B is a direct mapping.
- **Part A seams in the Swift host** (minimal, deleted with it): replace the
  `readLine` and `osascript` calls with a `HostPrompter` callback whose CLI
  implementation is the moved original code, and add session start/end
  callbacks. No other Swift host change (frozen).
- **App:** `MenuBarExtra`; minimum macOS 14 Sonoma (owner decision; newer features such as constant quality are detected at run time): status (Sharing / Paused / Needs
  permission), "Pair a device…", trusted devices with Revoke, Pause, Stop
  sharing, "Start with this Mac", Quit. While a session runs, a small
  borderless `NSPanel` banner shows who is connected plus Pause and Stop.
  Pairing windows draw the emblem with `EmblemRender.swift`.

### Process and thread model

One process. Main thread: SwiftUI. Part A: the Swift host's existing queues.
Part B: the Rust engine's threads (plan 09). Prompter calls arrive off the main
thread and hop to `@MainActor`; the waiting session blocks with today's
timeouts (pairing offer 2 min, one-off 25 s).

### Permissions (TCC)

- Screen Recording: `CGPreflightScreenCaptureAccess()` to detect,
  `CGRequestScreenCaptureAccess()` to prompt, poll every 1 s while onboarding is
  open so the grant is detected at once; offer "Relaunch" if macOS needs it.
- Accessibility: `AXIsProcessTrustedWithOptions` with the prompt option; same polling.
- Local Network: first Bonjour registration; `NSLocalNetworkUsageDescription`
  and `NSBonjourServices` (`_oyna._tcp`) in Info.plist.
- Grants follow the app's code signature (`dev.oyna.hostapp`); they
  survive the Part A → Part B switch because the engine is linked into the same
  binary.
- Not sandboxed (CGEvent posting), hardened runtime, Developer ID.

### Start at login

`SMAppService.mainApp.register()` behind the toggle; `.requiresApproval` →
"Open Login Items" via `SMAppService.openSystemSettingsLoginItems()`. On by
default after the first successful pairing (vision).

### Identity

`~/Library/Application Support/Oyna/device` (the path the README already
recommends), so a Mac paired with the CLI stays the same device in both parts.
`device.lock` (`flock`) stops two hosts opening the store at once; the second
exits with a clear message.

### Failure and recovery

- Port 5901 busy (CLI running) → banner "Another Oyna host is running" with "Quit it".
- Permission revoked while running → status Needs permission; session gets a `notice`.
- Engine crash ends the app; `SMAppService.mainApp` does not restart it
  (plan 02's login-window agent covers the signed-out case).
- Pause stops capture and sends a `notice`; the viewer keeps the last frame.

### Protocol / FFI changes

Part A: none. Part B: the app links `liboyna_host_ffi.a` (plan 09 M6).

## Milestones

Part A (interim, daily use):

| # | Change | Tests | Rig check |
|---|---|---|---|
| A1 | Split `OynaHostKit` library + CLI `main.swift`; no behaviour change | `build.sh`; `--help`, `--encodetest`, `--selftest` locally | Tauri viewer streams from the CLI host; `--pair-device` pairs |
| A2 | `HostPrompter` + session callbacks in the kit; CLI implementations are the moved original code | `swift test`: fake prompter accept/reject, one-off timeout | Phase 0 typed pairing and one-off flows unchanged |
| A3 | `App/` XcodeGen project, `HostEngineProtocol` + `SwiftKitEngine`, menu bar with Start/Stop/status; `App/build.sh` | `xcodebuild build` | App launches < 300 ms, menu opens < 50 ms, streams to Tauri |
| A4 | Onboarding with live grant detection; "Start with this Mac" via `SMAppService.mainApp`; `device.lock` | Unit: permission state machine with injected probes | Reboot, sign in: host running without opening it |
| A5 | Pairing (comparison + typed), one-off consent, trusted devices + Revoke, session banner with Pause/Stop | Unit: prompter timeouts; emblem view vs `docs/design/emblem.md` vectors | Pair Windows (Tauri) both ways; revoke; one-off from Honor; pause/resume ≤ 300 ms |
| A6 | Packaging: `.app` in `/Applications`, notarization script | `codesign --verify --deep --strict`, `spctl -a -vv` | Fresh macOS user: install, grant, pair, stream |

Part B (after plan 09 M5):

| # | Change | Tests | Rig check |
|---|---|---|---|
| B1 | `RustEngine` adapter over `crates/host-ffi`; debug setting chooses the engine | Swift tests against generated bindings with a fake engine config | Same rig list as A5 on the Rust engine |
| B2 | Rust engine becomes the only engine; `SwiftKitEngine` and the Swift host deleted (with 09 M7) | Local checks green; nightly rig run green | A week of daily use (plan 08) |

## File map

New: `macos-host/App/{project.yml, build.sh}`,
`macos-host/App/Sources/HostApp/{HostApp.swift, MenuContent.swift,
OnboardingView.swift, PermissionProbe.swift, PairingWindow.swift,
ConsentWindow.swift, SessionBanner.swift, TrustedDevicesView.swift,
LoginItem.swift, DeviceStoreLock.swift}`,
`macos-host/App/Sources/HostApp/Engine/{HostEngineProtocol.swift,
SwiftKitEngine.swift, RustEngine.swift}`,
`macos-host/App/Resources/{Info.plist, HostApp.entitlements, Assets.xcassets}`,
`macos-host/App/Tests/*`; `macos-host/Sources/OynaHostKit/{HostPrompter.swift,
HostCallbacks.swift}` (Part A only); `scripts/notarize-mac-host.sh`.

Modified (Part A): `macos-host/Package.swift`; `Sources/OynaHost/main.swift`;
`CoreListener.swift`, `Server.swift` (prompter seam only); `macos-host/build.sh`;
`macos-host/README.md`; `AGENTS.md`;
`docs/packaging.md`.

Moved (A1, no content change): `macos-host/Sources/OynaHost/*.swift`
except `main.swift` → `macos-host/Sources/OynaHostKit/`.

Deleted (B2): `SwiftKitEngine.swift`, `macos-host/Sources/OynaHostKit/`,
`macos-host/Sources/OynaHost/` (with plan 09 M7).

## Test plan

- Unit: `swift test` for the kit seams (Part A) and the app's view models and
  permission state machine (both parts).
- Integration: `--mock-stream` serves OYN1 and OYN2 through the app.
- Hardware: Windows PC (Tauri now, WinUI later) → Mac mini; Honor one-off; reboot test.
- Measure: app launch < 300 ms, menu open < 50 ms, idle memory < 100 MB, host
  CPU at 1440p60 < 5% (Part A within ±0.5% of the CLI; Part B per plan 09).

## Compatibility and rollback

Part A: no wire or IPC change; the CLI stays for the rig; rollback is "use
the CLI". Part B: wire-identical by plan 09's parity gate; rollback until B2 is
the debug engine setting. The identity directory is shared, so pairings survive
every switch.

## Risks

- Prompter seam changes a consent path's timing → move code verbatim, test each flag.
- TCC grant lost on rebuild (ad-hoc signature) → stable signing for rig builds.
- Part A work is partly thrown away → kept to two small seams; the UI is kept.

## Open questions / decisions for the user

Decided (2026-10-31): app name `Oyna Host`, bundle id
`dev.oyna.hostapp` until the Oyna rename; "Start with this Mac" turns on
automatically after the first pairing.
