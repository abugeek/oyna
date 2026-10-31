# 01 — macOS menu-bar host

Decision: D1 in the [design](../../design/phase-1-mac-mini-from-windows.md).
Dependencies: none. Unblocks 02, 05, 06-M4, 07-M2.

## Goal

The Mac host becomes a signed menu-bar app that starts with the Mac, asks for
permissions with an explanation, shows pairing, access requests and who is
connected in real windows, and offers Pause and Stop. The CLI keeps working for
the rig and CI.

**User-visible outcome:** after one setup, the Mac mini is reachable from the
Windows PC whenever it is on and someone is signed in, with no Terminal window.

**Non-goals:** login-window access (plan 02); virtual display (05); moving
capture, encode or the OPV1 read loop to Rust (D1 boundary); Mac App Store build;
the Oyna rename; Sparkle or auto-update wiring beyond a decision (Q2).

## Current state (verified)

- SwiftPM package `macos-host/Package.swift`: one executable target
  `OrchardPaneHost` plus `COPV2`; links `liborchardpane_core_ffi.a` and
  `liborchardpane_transport` from `target/release`; depends on
  `../apple-client-core` (`OrchardStreamCore`).
- `macos-host/build.sh` builds both Rust libraries, generates UniFFI Swift into
  `apple-client-core/Sources/OrchardStreamCore/Generated` (not committed), runs
  `swift build -c release`, and optionally signs with `ORCHARD_CODESIGN_IDENTITY`
  and identifier `dev.orchardpane.host`.
- `main.swift` (640 lines): hand-rolled flag parser (`--port` 5901, `--device-dir`,
  `--pair-device`, `--pair-typed`, `--accept-pairing`, `--accept-one-off`,
  `--require-consent`, `--view-only`, `--max-viewers`, `--list-devices`,
  `--revoke-device`, `--mock-stream`, `--selftest`, `--encodetest`, ...), then
  `HostAdvertiser`, `StreamServer`, `RunLoop.main.run()`.
- `CoreListener.swift`: device TLS on the public port, proxy to the loopback
  backend with `OPI2`. Pairing prompt reads stdin (`askPairing`, line ~297–320).
- `Server.swift`: `askHostUser` (line 253) runs `osascript` for one-off consent;
  `StreamServer`/`ClientSession` own capture, encode and the OPV1 read loop.
- `ApprovalRelay.swift`: forwards headless approval requests to trusted viewers.
- `Input.swift`: `InputInjector.ensureAccessibility()` (AX check).
- Identity: `--device-dir`; Keychain wrapping key in a GUI session, mode-0600
  `wrapping.key` fallback over SSH (Phase 0 note).
- CI: `.github/workflows/macos-host.yml` runs `build.sh`, `--help`,
  `--encodetest`, `--selftest`.
- Nothing uses `NSStatusItem`, `MenuBarExtra` or `SMAppService` (repo-wide grep).

## Design

### Components

```
macos-host/
  Package.swift            OrchardHostKit (library) + orchardpane-host (CLI)
  Sources/OrchardHostKit/  all current host files, unchanged except visibility
                           and the HostPrompter/HostObserver seams
  Sources/OrchardPaneHost/ main.swift (CLI only)
  App/                     XcodeGen project for OrchardPane Host.app
    project.yml
    Sources/HostApp/       SwiftUI MenuBarExtra, onboarding, prompts, banner
    Resources/Info.plist, HostApp.entitlements
```

- **`HostEngine`** (new, in the kit): owns `CoreDevice`, `CoreListener`,
  `StreamServer`, `HostAdvertiser`, `ApprovalRelay`. `start(config)`,
  `stop()`, `pause()`, `resume()`, `openPairingOffer()`, `revoke(key)`,
  `trustedDevices()`. The CLI and the app both build a `HostConfig` and call it.
- **`HostPrompter`** protocol: `confirmPairing(code, emblem, peer) async -> Choice`,
  `enterTypedCode(peer) async -> String?`, `askOneOff(peer, warning) async -> ViewerDecision`.
  CLI implementation = today's `readLine`/`osascript` code moved verbatim.
  App implementation = SwiftUI windows (emblem drawn with `EmblemRender.swift`).
- **`HostObserver`** protocol: `sessionStarted(peer, deviceName, permissions)`,
  `sessionEnded`, `pairingOfferChanged`, `permissionProblem(kind)`, `stats`.
- **App:** `MenuBarExtra` (macOS 13+) with status (Sharing / Paused / Needs
  permission), "Pair a device…", trusted devices with Revoke, Pause, Stop sharing,
  "Start with this Mac" toggle, Quit. While a session runs, a small floating
  banner (borderless `NSPanel`) shows who is connected plus Pause and Stop.

### Process and thread model

One process. The app's main thread runs SwiftUI. `HostEngine` keeps the
existing queues (`orchardpane.core.listener`, per-session threads, VideoToolbox
callback queues). Prompter calls arrive on background threads and hop to
`@MainActor`; the waiting session thread blocks on a semaphore with the same
timeouts as today (pairing 2 min offer, one-off 25 s).

### Permissions (TCC)

- Screen Recording: `CGPreflightScreenCaptureAccess()` to detect,
  `CGRequestScreenCaptureAccess()` to prompt, then poll every 1 s while the
  onboarding window is open to detect the grant (vision: detected the moment it
  is granted). macOS may need the app relaunched after granting; the app offers
  "Relaunch" when preflight is still false after the grant.
- Accessibility: `AXIsProcessTrustedWithOptions` with the prompt option; poll the same way.
- Local Network: triggered by the first Bonjour advertisement; `NSLocalNetworkUsageDescription`
  and `NSBonjourServices` (`_orchardpane._tcp`) in Info.plist.
- Grants are keyed to the code signature: the app and CLI use different
  identifiers (`dev.orchardpane.hostapp`, `dev.orchardpane.host`), so each needs its own grant.
- Not sandboxed (CGEvent posting needs it), hardened runtime on, Developer ID.

### Start at login

`SMAppService.mainApp.register()` behind the toggle; status read from
`SMAppService.mainApp.status` (`.requiresApproval` → "Open Login Items" button
using `SMAppService.openSystemSettingsLoginItems()`). Default on after the first
successful pairing (vision: starts quietly once a device is paired).

### Identity

The app uses `~/Library/Application Support/OrchardPane/device` (the path the
README already recommends), so a Mac that was paired with the CLI stays the same
device. A lock file (`device.lock`, `flock`) stops the CLI and the app from
opening the store at once; the second process exits with a clear message.

### Failure and recovery

- Port 5901 busy (CLI still running) → banner "Another OrchardPane host is
  running" with "Quit it" (sends SIGTERM to the pid in the lock file).
- Permission revoked while running → `SCStreamErrorDomain -3801` mapped to
  `permissionProblem(.screenRecording)`; status turns to Needs permission; the
  session gets a `notice` packet.
- Engine crash: the app runs the engine in-process, so a crash kills the app;
  `SMAppService.mainApp` does not restart it. Add `KeepAlive` only through the
  login-window path (02). Logged with `os.Logger` at the existing `log()` points.
- Pause: stops capture and sends a `notice`; the viewer keeps the last frame
  (existing viewer behaviour on no frames).

### Protocol / FFI changes

None. The app uses existing UniFFI calls through `OrchardStreamCore`.

## Milestones

| # | Change | Tests | Rig check |
|---|---|---|---|
| M1 | Split `OrchardHostKit` library + CLI `main.swift`; `public` where needed. No behaviour change. | `build.sh`; CI `--help`, `--encodetest`, `--selftest` | Tauri viewer streams from the CLI host; `--pair-device` pairs |
| M2 | `HostPrompter` + `HostObserver` seams; CLI implementations move existing code verbatim; `HostEngine` wraps start/stop. | Kit unit tests (`swift test`) with a fake prompter: pairing accept/reject, one-off refuse after timeout | Phase 0 typed pairing and one-off flows unchanged |
| M3 | `App/project.yml` (XcodeGen), menu bar with Start/Stop and status, Info.plist, entitlements, signing via `ORCHARD_CODESIGN_IDENTITY`; `App/build.sh` | `xcodebuild build`; CI job builds the app unsigned | App launches in < 300 ms (Instruments "App Launch"), streams to Tauri viewer |
| M4 | Onboarding: Screen Recording, Accessibility, Local Network explained first, grants detected live; "Start with this Mac" via `SMAppService.mainApp`; `device.lock` | Unit: permission state machine with injected probes | Reboot Mac, sign in, host is running without opening it |
| M5 | Pairing, typed pairing and one-off consent windows; trusted devices list with Revoke; emblem rendering | Unit: prompter timeouts; snapshot test of the emblem view against `docs/design/emblem.md` vectors | Pair Windows (Tauri) by comparison and typed; revoke; one-off from Honor |
| M6 | Session banner (who, Pause, Stop); Pause/Resume in engine; `notice` on pause | Unit: engine pause stops capture callbacks | Pause from banner, viewer keeps last frame and resumes ≤ 300 ms |
| M7 | Packaging: `.app` in `/Applications`, notarization script, CLI embedded at `Contents/Helpers/orchardpane-host` for rig use | `codesign --verify --deep --strict`, `spctl -a -vv` | Fresh macOS user: install, grant, pair, stream |

## File map

New: `macos-host/Sources/OrchardHostKit/HostEngine.swift`, `HostPrompter.swift`,
`HostObserver.swift`, `DeviceStoreLock.swift`; `macos-host/App/project.yml`,
`App/build.sh`, `App/Sources/HostApp/{HostApp.swift, MenuContent.swift,
OnboardingView.swift, PermissionProbe.swift, PairingWindow.swift,
ConsentWindow.swift, SessionBanner.swift, TrustedDevicesView.swift,
LoginItem.swift}`, `App/Resources/{Info.plist, HostApp.entitlements, Assets.xcassets}`;
`macos-host/Tests/OrchardHostKitTests/*`; `scripts/notarize-mac-host.sh`.

Modified: `macos-host/Package.swift` (library + CLI + test target);
`Sources/OrchardPaneHost/main.swift` (CLI only, uses `HostEngine`);
`CoreListener.swift`, `Server.swift` (call the prompter/observer instead of
`readLine`/`osascript`); `macos-host/build.sh`; `macos-host/README.md`;
`.github/workflows/macos-host.yml` (app build job); `AGENTS.md` (Mac app commands);
`docs/packaging.md`.

Moved (no content change in M1): `macos-host/Sources/OrchardPaneHost/*.swift`
except `main.swift` → `macos-host/Sources/OrchardHostKit/`.

Deleted: none.

## Test plan

- Unit (`swift test --package-path macos-host`): prompter timeouts and defaults,
  permission state machine, engine start/stop/pause idempotence, lock contention.
- Integration: `scripts/mock-opv1-host.py`-style smoke reused against
  `--mock-stream` to check the kit still serves OPV1 and OPV2.
- UI: XCUITest is optional; manual script in plan 08 covers onboarding.
- Hardware: Windows PC (Tauri viewer) → Mac mini; Honor one-off; reboot test.
- Measure: app launch < 300 ms, menu open < 50 ms, idle memory < 100 MB,
  host CPU at 1440p60 < 5% (unchanged from CLI ±0.5%).

## Compatibility and rollback

No wire change; OPV1/OPV2/OPA1/OPA2 untouched. No Tauri IPC change. The CLI
stays for rig and CI; rollback is "use the CLI". The app and CLI share the
device directory, so switching back keeps pairings.

## Risks

- Prompter refactor changes timing of a consent path → move code verbatim in M2, test each flag.
- TCC grant lost on rebuild (ad-hoc signature) → document stable signing; CI build unsigned only.
- XcodeGen is a new build dependency → already used by `docs/ios-client/project.yml`.

## Open questions / decisions for the user

- **Q1** App name and bundle id before the rename: `OrchardPane Host`,
  `dev.orchardpane.hostapp`? (Recommended; changing later costs one TCC re-grant.)
- **Q2** Mac auto-update: Sparkle 2 (open source, EdDSA-signed feed, no account)
  now, or manual download until the Oyna release? Recommended: decide in 08,
  not needed for Phase 1 daily use.
- **Q3** Start with this Mac on by default after first pairing? Recommended yes (vision).
