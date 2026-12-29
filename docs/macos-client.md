# Native macOS app: build, permissions and distribution

Oyna now uses a native SwiftUI/AppKit Mac app. The old Tauri desktop UI was retired in commit `7105e741`. The native Mac interface supports opening another device and sharing this Mac in the full direct edition. These are user-facing actions within one product, not separate product architectures.

## Build the app

From the repository root, on a Mac with the required Xcode, XcodeGen and Rust toolchain (see `Cargo.toml`):

```sh
npm run build:macos
```

This invokes `macos-host/App/build.sh`, builds the shared native dependencies, and produces the actual native `.app` under `macos-host/App/.build/Build/Products/Release/Oyna.app`. The separate developer CLI/package entry is `npm run build:macos:cli`; it is still used by packaging and tests and is not the user-facing application. Explicitly unsigned CI builds remain supported; local signed builds use the intended Apple development team. See [Apple signing](apple-signing.md).

## Local network and consent

Local Network access, Screen Recording, and Accessibility are distinct system permissions. Grant only the permissions required for the user's chosen action, with the normal macOS consent UI. Missing screen-share/control permissions must not prevent users from opening the app or viewing an already authorized device. Never bypass macOS security settings or imply that a development-signed copy proves the downloaded release has the same grants.

The current native app's Info.plist declares a local-network usage description. The actual direct Mac bundle identifier is `oyna.abugeek.macos`; the existing App Store platform record uses `oyna.abugeek.ios` and remains separate from the direct host identity.

## Distribution

- **Full direct Mac:** developer-ID signed, hardened-runtime notarized package. Retain the full existing product capabilities until explicitly retired and verified. See [packaging](packaging.md) and [signing](apple-signing.md).
- **Native Mac Store: deferred.** Owner chose the full direct-download Mac app on 2026-12-27. The optional future sandbox-compatible limited edition and build-probe evidence remain documented in [Mac TestFlight readiness](macos-testflight-readiness.md); no placeholder or Store build is currently scheduled.
- **iPhone/iPad:** existing native TestFlight build and separate widget signing configuration remain unchanged.

## Verified state (2026-12-27)

The iPhone/iPad 1.0 (1) internal TestFlight build processed successfully. The Apple Silicon direct Mac 0.3.5 (1) was signed, notarized and stapled, and the extracted package passed Gatekeeper validation. A reduced core/viewer link experiment, component rendering tests and sandbox build-only probe verified packaging boundaries, not functional Store viewer or installed-host behavior. Real-device qualification of the exact notarized Mac and installed iPhone beta is still outstanding. Do not treat an older development-signed host, a build-only probe or historical Tauri tests as current runtime evidence.

See [Mac host dependency audit](mac-host-dependency-audit.md) for details. Historical Tauri build instructions and their original experimental evidence remain in Git history, not the present build workflow.
