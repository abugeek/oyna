# Packaging, signing and releases

`npm run tauri:build` produces the installer for the current platform.
`npm run prepare:host` (run automatically by the Tauri `beforeBuildCommand`) builds
the platform's stream host and places it as a sidecar:

| Platform | Host | Sidecar file |
| --- | --- | --- |
| Windows | `oyna-win-host` (NVENC) | `src-tauri/binaries/oyna-win-host-<triple>.exe` |
| macOS | `oyna-host` (Swift, `macos-host/build.sh`) | `src-tauri/binaries/oyna-host-<triple>` |

The Host tab starts the sidecar next to the app executable.

Two scripts add what Tauri's bundler does not do: `scripts/make-macos-installer.sh`
builds a versioned, drag-to-Applications `.dmg` from a built `Oyna.app`, and
`windows-app/scripts/release-windows.ps1` builds the Velopack channel packages for
the WinUI app. Both read the app version from one place, the repository-root
`VERSION` file.

## One release, end to end

Steps 1–5 run on the Mac that has the Developer ID certificate and the Tauri
toolchain; step 6 runs on Windows; step 7 is uploads only.

| # | What | Where | Command |
| --- | --- | --- | --- |
| 1 | Bump the version in one commit | Mac | edit `VERSION`, `hostVersion`, `MARKETING_VERSION` (see below) |
| 2 | Tests | Mac | `cargo fmt --all -- --check` · `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` · `cargo test --workspace --exclude oyna-tauri --exclude oyna-e2e-tests` · `npm run check:ipc` · `npm --prefix ui run typecheck` |
| 3 | Build the Mac app (and the Tauri bundle, if shipping it) | Mac | `macos-host/App/build.sh` and/or `npm run tauri:build` |
| 4 | Sign, notarize, package the Mac app | Mac | `OYNA_CODESIGN_IDENTITY="Developer ID Application: … (TEAMID)" OYNA_NOTARY_PROFILE=oyna-notary bash scripts/make-macos-installer.sh` |
| 5 | Manual checks from plan 08 | Mac | compatibility with the oldest supported version, Tauri regression list, accessibility checklist, visual checks |
| 6 | Build, sign and pack the Windows app | Windows | `pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta` |
| 7 | Publish | any | upload `dist/Oyna-<version>.dmg` + `dist/SHA256SUMS` to the Mac download page; upload `dist/windows/*` to the channel feed |

Promotion and rollback reuse the same signed files, not a rebuild:

- **beta → stable** upload the beta's exact files to the `stable` feed. The
  updater keeps the previous package, which is the one-click rollback target
  (plan 19 RL3).
- **Mac** has no updater in Phase 1: a new DMG is a manual download, and the
  version/release-date exchange is what warns a Windows viewer that the Mac is
  old (plan 19 RL1).

## Bumping the version

`VERSION` (repository root, one line, `major.minor.patch`) is the single source
of the app version. Everything else must agree with it, and one commit updates
all of it:

```bash
$EDITOR VERSION                                          # 0.1.0 -> 0.2.0
$EDITOR macos-host/Sources/OynaHostKit/Log.swift          # public let hostVersion = "0.2.0"
$EDITOR macos-host/App/project.yml                       # MARKETING_VERSION: "0.2.0"
bash scripts/make-macos-installer.sh --check             # prints every place, no build
```

- `hostVersion` is compiled into the host's `--help` and hello message, so it
  cannot be patched after the build.
- `MARKETING_VERSION` reaches the app through Xcode's `Info.plist`; the installer
  script stamps the packaged copy if it disagrees with `VERSION`.
- `--check` exits 0 and prints the drift; add `--strict` to make drift a failure
  (that is the form to use in CI).
- `Cargo.toml`'s `workspace.package.version` is still `1.0.0`: the crates are
  versioned as libraries today, separately from the app. Plan 19 asks for one
  version across apps and host; that unification is not done, and this file
  documents the gap rather than hiding it.
- `CURRENT_PROJECT_VERSION` (the bundle build number) is left alone; the script
  sets it to the same version when it stamps `Info.plist`.

## macOS (you can do this)

### Installer script

```bash
# Local build: ad-hoc signature, no notarization. The DMG still mounts and runs.
bash scripts/make-macos-installer.sh

# Release build: Developer ID signature, notarize app and disk image, staple.
OYNA_CODESIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" \
OYNA_NOTARY_PROFILE=oyna-notary \
  bash scripts/make-macos-installer.sh

# An app somewhere else, and a different output directory.
bash scripts/make-macos-installer.sh -o /tmp/oyna-dist "/path/to/Oyna.app"
```

It writes `dist/Oyna-<version>.dmg` and `dist/SHA256SUMS`:

- the image holds `Oyna.app` and an `Applications` symlink, which is the
  drag-to-Applications layout;
- the app is copied to a staging directory first, so the Xcode build product is
  never modified;
- the copy is signed after `Info.plist` is stamped (`codesign --force --deep`,
  `--options runtime` for a real identity, `--timestamp` only when notarizing),
  then verified with `codesign --verify --deep --strict`;
- `OYNA_NOTARY_PROFILE` names a profile created once with
  `xcrun notarytool store-credentials oyna-notary --apple-id … --team-id … --password …`;
  the app is notarized (zipped) and stapled, then the DMG is notarized and
  stapled, and `spctl` must accept both. Without the variable the step is skipped
  and says so.
- `--check` reports versions only; `--strict` fails on drift; `--keep-staging`
  leaves the temporary directory behind.

The window background and icon positions are not scripted: that needs Finder
automation against the mounted image, which is fragile on a headless or locked
Mac. The image opens with the two icons; the `Applications` symlink is the part
that matters.

Check a produced file the way a downloader does:

```bash
cd dist && shasum -a 256 -c SHA256SUMS
hdiutil attach Oyna-0.1.0.dmg      # /Volumes/Oyna 0.1.0
hdiutil detach "/Volumes/Oyna 0.1.0"
```

`dist/` is git-ignored: the DMG is a build artifact, the script is the source.

### Tauri bundle and signing secrets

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

## Windows release (config only, not yet run)

`windows-app/` holds the release configuration and the script; the WinUI project
it publishes (`windows-app/Oyna.WinUI/Oyna.WinUI.csproj`) is not in the repository
yet, so **none of this has been executed**. It was written on macOS and is
unverified until someone runs it on Windows.

Files:

| File | Holds |
| --- | --- |
| `windows-app/packaging/velopack.json` | pack id/title/authors, main executable, pack and output directories, icon, shortcuts, delta mode, `Setup.exe` name, timestamp URL, channels (`stable`, `beta`, default `beta`), feed base URL. The version is not stored here: `packVersionFrom` names `VERSION`. |
| `windows-app/scripts/release-windows.ps1` | publishes, signs, packs, verifies, writes `SHA256SUMS` |

What a Windows machine runs, from the repository root in PowerShell 7:

```powershell
# Once per machine
winget install Microsoft.DotNet.SDK.8
dotnet tool install --global vpk
# signtool.exe comes from the Windows 10/11 SDK (Signing Tools)

# The release
$env:WINDOWS_CERT_THUMBPRINT = 'A1B2C3…'          # 40 hex chars, cert in CurrentUser\My
pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta

# A local, non-publishable build (the script refuses a release without a signature)
pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta -Unsigned

# Reuse a publish directory (no dotnet publish), e.g. to re-pack after a config change
pwsh -File .\windows-app\scripts\release-windows.ps1 -Channel beta -SkipBuild
```

The script:

1. reads `VERSION` (or `-Version`), rejects anything that is not SemVer 2.0;
2. **refuses to continue** without `WINDOWS_CERT_THUMBPRINT` unless `-Unsigned`
   is passed, and marks an unsigned output with `UNSIGNED-BUILD.txt`;
3. `dotnet publish windows-app/Oyna.WinUI/Oyna.WinUI.csproj -c Release -r win-x64
   --self-contained true -p:WindowSDKSelfContained=true` — the exact command the
   script runs is:

   ```powershell
   dotnet publish windows-app/Oyna.WinUI/Oyna.WinUI.csproj `
       -c Release -r win-x64 --self-contained true `
       -p:PublishSingleFile=false -p:WindowsAppSDKSelfContained=true `
       -p:Version=<version> -p:InformationalVersion=<version> `
       -p:ContinuousIntegrationBuild=true -o windows-app/artifacts/publish
   ```

   `--self-contained true` and `-p:WindowsAppSDKSelfContained=true` are what put
   the .NET 8 runtime **and** the Windows App SDK inside the package, so a user
   PC does not need the .NET Desktop Runtime or the Windows App Runtime
   installed; leave both flags on, or `Setup.exe` depends on runtimes the user
   may not have.
4. `signtool sign /sha1 <thumbprint> /fd sha256 /td sha256 /tr <timestampUrl>`
   on `Oyna.WinUI.exe` and checks the signature is `Valid`;
5. `vpk pack --packId Oyna --packVersion <version> --packDir … --outputDir
   dist/windows --channel <channel> --mainExe Oyna.WinUI.exe --framework
   net8.0-x64-desktop --shortcuts Desktop,StartMenu --delta BestSpeed
   --signParams "/sha1 <thumbprint> …"`, so Velopack signs `Setup.exe`, its
   updater and the package payload with the same certificate;
6. requires `dist/windows/Setup.exe` to exist and, when signed, `Setup.exe`'s
   `Get-AuthenticodeSignature` to be `Valid`;
7. writes `dist/windows/SHA256SUMS` and prints the publish and promote steps.

The script also builds `oyna-windows-host --release --bin oyna-win-host` and
copies `oyna-win-host.exe` beside `Oyna.WinUI.exe` before packing. The app uses
that sibling as its Windows Graphics Capture worker (WinUI cannot run the
capture loop itself); a package that loses the file falls back to DXGI, which
returns a black desktop on some NVIDIA drivers. Velopack updates replace the
whole payload, so the worker ships with every version.

Publishing is a file upload, not an API call: every file in `dist/windows/`
(`Setup.exe`, the `*-full.nupkg` and `*-delta.nupkg` files, and the channel's
`releases.*.json` manifest) goes to `https://downloads.oyna.dev/windows/<channel>/`
over HTTPS. Keep the previous version's files in place — that package is the
rollback target (plan 19 RL3) — and promote to `stable` by uploading the beta's
exact files, so the signed bytes are identical.

## Windows (no certificate yet)

Without a code-signing certificate the installer still works, but Windows
SmartScreen shows "Windows protected your PC / unknown publisher" until the
download builds reputation. That is the current state and is acceptable for
testing and for a small audience who know to choose "More info > Run anyway".
`release-windows.ps1 -Unsigned` exists for exactly that case.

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
