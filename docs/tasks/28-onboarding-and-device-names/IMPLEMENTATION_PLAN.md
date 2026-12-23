# 28 — Onboarding on every app, and device names people choose

Status: planned (decisions locked 2026-11-16). Builds on task 27: onboarding
teaches the three connection types defined there.

## 1. Problem

- **Names are raw system values.** Windows uses `Environment.MachineName`
  (`DESKTOP-7F3K2QJ`, `windows-app/Oyna.WinUI/App.xaml.cs:27`), Android uses
  `Build.MODEL` (`SM-S918B`, `android-client/.../DeviceCore.kt:217`), the macOS
  host uses `gethostname` (`Alis-MacBook-Air.local`,
  `crates/host-macos/src/ffi_host.rs`), and iOS 16+ only gets `"iPhone"`. The
  name is passed in fresh on every launch and is never chosen by the person.
- **No onboarding** except the macOS host's permission window. Nothing explains
  what Oyna is, the connection types, or why each permission is needed.

## 2. Decisions

| Topic | Decision |
| :--- | :--- |
| Default name | Friendly guess, prefilled and editable in onboarding and in Settings. |
| Renaming | New name is signed and sent to Saved and My Devices; peers may also keep a local nickname. |
| Depth | Short (under a minute, 4–6 screens) + a "Get to know Oyna" page + first-use hints. |
| Topics | Name, what Oyna does, role choice, connection types, platform permissions, pair a first device (skippable). |
| Content | One shared step script; each app draws it natively. |
| Re-show | "Show the welcome tour again" in Settings/Help; a one-card "New in Oyna" after big feature updates. |
| Languages | English (default/fallback), Uzbek (Latin), Russian; string files set up so more can be added. |
| Data collection | None. Opt-in crash reports only: "Report a problem" shows the redacted report, then opens a prefilled GitHub issue in the browser. No server. |

## 3. Device name

### 3.1 Owned by the core

- Store the chosen name next to the identity (`<data_dir>/device-name`,
  plain UTF-8, validated by `pairing::validate_name`). New core API:
  `Core::device_name()`, `Core::set_device_name(name)`,
  `Core::has_chosen_name()`.
- Platforms stop passing a raw system name on every open. They pass the
  friendly **guess** only as a fallback used until the person picks a name
  (`oyna_identity_open(data_dir, fallback_name)` keeps its signature on
  Windows; UniFFI gains the same meaning).
- Windows multi-instance dev mode (`InstanceId`) keeps appending
  ` (instance)` at display time only, never stored.

### 3.2 Friendly guess per platform

| Platform | Source | Example |
| :--- | :--- | :--- |
| macOS | `SCDynamicStoreCopyComputerName` (the name in System Settings) | "Ali's MacBook Air" |
| Windows | User display name (`Windows.System.User` / `GetUserNameEx(NameDisplay)`) first word + chassis type from `Win32_SystemEnclosure` (Laptop / Desktop / Tablet) | "Ali's Laptop" |
| Android | `Settings.Global.DEVICE_NAME` (API 25+, the name set in phone settings), else `Build.MANUFACTURER` + marketing model | "Galaxy S23" |
| iOS / iPadOS | `UIDevice.current.model` ("iPhone"/"iPad"); user-assigned name needs Apple's `user-assigned-device-name` entitlement — apply for it, use it if granted | "iPhone" → person edits |
| Linux | `hostnamectl --pretty`, else hostname | "Ali's ThinkPad" |

No first name is ever sent anywhere until the person confirms the name.

### 3.3 Renaming propagates

- New signed control message `NameUpdate { name, counter, signature }` sent at
  the start of each session with a Saved or My Device when the peer's stored
  name differs. Peers verify with the stored public key and update
  `TrustedDevice::name`.
- For My Devices, also re-issue the device's introduction record with the new
  name (higher counter) so devices that are offline from each other converge.
- `TrustedDevice::nickname: Option<String>` — a local override set from the
  device page ("Rename on this device only"). UI shows `nickname ?? name`.
  Lands in the same trust-store format bump as task 27 (`FORMAT_VERSION = 2`).
- Where the name is advertised on the LAN (Bonjour instance name, host
  advert), restart the advert with the new name.

### 3.4 Tests

- `set_device_name` validation (empty, too long, control characters).
- `NameUpdate` signed by the wrong key is refused; replayed lower counter is
  ignored; nickname survives a `NameUpdate`.
- Introduction re-issue updates the name on a third My Device.

## 4. Onboarding

### 4.1 Shared step script

`docs/onboarding/steps.json` (copied into each app at build time) plus
strings in each app's normal localisation files, keyed by step id.

```json
{
  "version": 1,
  "steps": [
    { "id": "welcome",      "platforms": ["*"] },
    { "id": "name",         "platforms": ["*"], "required": true },
    { "id": "role",         "platforms": ["windows", "macos", "linux", "android"] },
    { "id": "connections",  "platforms": ["*"] },
    { "id": "permissions",  "platforms": ["*"], "per_platform": true },
    { "id": "pair_first",   "platforms": ["*"], "skippable": true }
  ],
  "whats_new": [
    { "id": "drop", "min_version": "x.y.0" }
  ]
}
```

- A Rust test (`crates/core` or a small `crates/onboarding-spec` test crate)
  parses the file and checks every step id has a string in every app's
  string table (`.resw`, `strings.xml`, `Localizable.strings`), so apps cannot
  drift.

### 4.2 Screens

1. **Welcome** — one line: "Oyna connects your screens, mouse, clipboard and
   files across all your devices." Continue.
2. **Name this device** — prefilled guess (3.2), text field, small preview of
   how it appears on another device (name + platform icon + emblem). Required.
   > Step 3 and its Settings row were removed on 2026-12-23 at the owner's
   > request: every device can both view and share, so there is nothing to choose.
3. **What will you do here?** — "Share this screen", "View other screens",
   "Both". Sets which services start (host engine, discovery, permissions
   asked in step 5). Changeable in Settings. iOS/iPadOS skip it: viewing only.
4. **Three ways to connect** — one card each, from task 27:
   - Just This Once — "A quick visit. Nothing is saved."
   - Saved — "A device you use often, like a work PC or a friend's laptop."
   - My Devices — "Only your own devices. They share clipboard, files and more."
5. **Permissions** — only those the platform needs, each with a
   one-line reason and a button that opens the right system page; status ticks
   live. Per platform:
   - Windows: firewall/private network prompt; (host) none extra.
   - macOS: Screen Recording, Accessibility, Local Network (extends the
     existing `DevicesView.swift` permission rows).
   - Android: notifications, local network/nearby devices, battery
     optimisation exemption, (host) screen capture consent at first share,
     accessibility service only when shared pointer arrives.
   - iOS/iPadOS: Local Network, notifications.
   - Linux: portal permissions (Wayland) explained.
   Missing permissions never block finishing; the home screen shows a banner.
6. **Pair your first device** — shows this device's QR / code, or "Find
   nearby". Skip → home.

### 4.3 After onboarding

- **Get to know Oyna** page in Help: deeper explanations of each connection
  type, Drop, clipboard, shared pointer etc. (fills in as features ship).
- **First-use hints**: a one-time tip the first time a feature appears (first
  session pill, first Drop, first time pointer hits an edge). Stored per hint
  id, dismissible, never shown twice.
- **Replay**: Settings → Help → "Show the welcome tour again" (name step shows
  the current name).
- **New in Oyna**: after an update whose version crosses a `whats_new` entry,
  show one card on next launch. Never more than one card per launch.
- State stored per app (`onboarding_version_done`, `hints_seen`, last
  `whats_new` shown). macOS keeps using its existing `hasOnboarded` probe,
  extended with a version.

## 5. Per-app work

| App | Where | Notes |
| :--- | :--- | :--- |
| Windows (WinUI 3) | new `OnboardingWindow` / frame in `windows-app/Oyna.WinUI`, gate in `App.xaml.cs` before `MainWindow` | Settings page gains "Device name" field |
| macOS host | extend `HostApp.swift` onboarding window | replace `ffi_host::hostname()` default with computer name |
| iOS / iPadOS | SwiftUI flow in `ios-client/Sources/App`, shared views in `apple-client-core` if useful | iPad layout uses two columns |
| Android | `OnboardingActivity` launched from `MainActivity` when not done | replace `Build.MODEL` defaults in `DeviceCore.kt` |
| Linux | when the Linux app exists | — |

## 6. Delivery order

1. Core: device-name storage + API, `NameUpdate`, nickname (with task 27's
   store bump).
2. FFI + bindings.
3. `docs/onboarding/steps.json` + drift test.
4. Apps in parallel: Windows, macOS, iOS/iPadOS, Android (one PR each).
5. Get-to-know page, hints and What's new.

## 7. Verification

- `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`.
- App builds: `dotnet build windows-app/Oyna.WinUI.sln`, `macos-host/build.sh`,
  Android Gradle, iOS Simulator.
- Manual, per app: fresh install shows onboarding; guessed name is readable;
  rename in onboarding and later in Settings; a paired Saved and My Device both
  show the new name after reconnecting; nickname stays; replay works; skipping
  pairing lands on home; a denied permission shows the home banner.
