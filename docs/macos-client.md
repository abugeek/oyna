# macOS client build and local-network notes

The same Tauri client runs on macOS. Build it on the Mac:

```sh
npm --prefix ui ci
node scripts/tauri.js build --bundles app
```

The app bundle is written to:

```text
target/release/bundle/macos/OrchardPane.app
```

A full `npm run tauri:build` also tries to build a DMG. That step needs a GUI
Finder session and may fail over SSH; the `.app` is still produced. Use
`--bundles app` for headless or CI builds.

## Local Network permission

macOS 15 and later gate outgoing TCP/UDP and Bonjour traffic to local-network
addresses behind **Privacy & Security > Local Network**. The app's
`src-tauri/Info.plist` declares:

- `NSLocalNetworkUsageDescription`
- `NSBonjourServices` (`_orchardpane._tcp`, `_rfb._tcp`)

The first LAN operation shows an Allow prompt. If the app is unsigned or only
ad-hoc signed, macOS may deny the operation without a usable prompt; the
symptom is:

```text
connect to 192.168.1.5:5901: No route to host (os error 65)
```

Loopback connections still work, which can make this look like a host or
transport bug.

## Signing

Sign with an Apple-issued identity for local-network privacy to track the app
reliably:

```sh
security find-identity -v -p codesigning
export APPLE_SIGNING_IDENTITY="Apple Development: Your Name (TEAMID)"
node scripts/tauri.js build --bundles app
```

The build must run from a session with the login keychain unlocked. Signing
over SSH can fail with `errSecInternalComponent` while the keychain is locked;
run the build from the Mac's GUI terminal or unlock the keychain first.

After installing/launching the signed app, approve the **Local Network**
prompt. The setting is at:

```text
System Settings > Privacy & Security > Local Network
```

## Current verification

- Built `OrchardPane.app` on macOS 27 / Apple Silicon.
- Signed with an Apple Development identity and granted Local Network.
- The Mac client connected directly to the Windows NVENC host over UDP/OPV2:
  `2560x1440`, HEVC, 120 fps requested; the host encoded at ~120 fps.
- A loopback TCP proxy also proved the Mac client transport/UI can connect
  before the permission was granted.
- Mac-side pointer/input verification is still in progress: synthetic
  AppleScript clicks reach the app controls, but the video canvas did not yet
  produce a host mouse event in automation. Test with a physical click/pointer
  lock and inspect the client status before treating Mac input as complete.

## Distribution follow-up

- Use a Developer ID Application certificate and notarize the final `.app`/DMG.
- Keep the bundle identifier stable (`dev.orchardpane.app`); local-network
  privacy is tied to the code-signing identity.
- Add a short first-run explanation before the Local Network prompt so users
  understand why LAN access is required.
- The DMG script should run in a GUI session; CI can build the `.app` and use a
  separate packaging job.
