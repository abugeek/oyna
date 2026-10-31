# Packaging and signing

`npm run tauri:build` produces the installer for the current platform.
`npm run prepare:host` (run automatically by the Tauri `beforeBuildCommand`) builds
the platform's stream host and places it as a sidecar:

| Platform | Host | Sidecar file |
| --- | --- | --- |
| Windows | `oyna-win-host` (NVENC) | `src-tauri/binaries/oyna-win-host-<triple>.exe` |
| macOS | `oyna-host` (Swift, `macos-host/build.sh`) | `src-tauri/binaries/oyna-host-<triple>` |

The Host tab starts the sidecar next to the app executable.

## macOS (you can do this)

The release workflow signs and notarizes when these repository secrets exist;
without them it builds an unsigned app.

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64 of a **Developer ID Application** certificate exported as `.p12` (`base64 -i cert.p12 \| pbcopy`) |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password |
| `APPLE_SIGNING_IDENTITY` | e.g. `Developer ID Application: Your Name (TEAMID)` |
| `APPLE_ID` | Apple ID email used for notarization |
| `APPLE_PASSWORD` | An app-specific password for that Apple ID |
| `APPLE_TEAM_ID` | Your 10-character team ID |

Notes:
- The certificate must be **Developer ID Application**, not the *Apple Development*
  certificate used for local testing. Distribution outside the App Store needs it.
- Screen Recording and Accessibility are granted by the user per binary path and
  signature. A stable signature keeps those grants across updates, which is the
  main reason to sign the bundled host.
- To sign the host locally for testing, set `OYNA_CODESIGN_IDENTITY` before
  `macos-host/build.sh`.

## Windows (no certificate yet)

Without a code-signing certificate the installer still works, but Windows
SmartScreen shows "Windows protected your PC / unknown publisher" until the
download builds reputation. That is the current state and is acceptable for
testing and for a small audience who know to choose "More info > Run anyway".

Options when you want to remove the warning, none of which need an Apple account:

1. **Azure Trusted Signing** (Microsoft, about $10/month). Needs an Azure account
   and identity validation; check current eligibility for individuals in your
   country before relying on it.
2. **SignPath Foundation** (free). For open-source projects only: the repository
   must be public with an OSI license (this repo is MIT but currently private).
3. **A commercial OV/EV certificate** from a certificate authority (OV from
   roughly $100-300/year; EV removes SmartScreen warnings immediately but
   needs a hardware token or cloud HSM).

Whichever you choose, the Tauri config takes a `bundle.windows.signCommand` (or
`certificateThumbprint`); nothing in the repo needs to change until then.
Do not commit certificates or passwords; use repository secrets.

## Android and iOS

- Android: the debug APK is signed with the local debug keystore, so an installed
  copy can only be updated by an APK signed with the same keystore. A release build
  needs your own keystore.
- iOS: the viewer and the hosting spike are signed with team `JVSN9NMGVQ` through
  Xcode automatic signing and a connected device.
