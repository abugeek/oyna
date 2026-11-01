# Phase 1 progress ledger

Updated automatically as milestones land. One line per milestone; the plan file
holds the detail, this file holds the truth about what is done.

Legend: `[ ]` not started · `[~]` in progress · `[x]` done · `[!]` blocked on
hardware or the owner · `[-]` dropped by owner decision.

## Stage 0 — baseline

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [~] | 07-M0a `--dump-frame-on-idle` | | kit writes `frame-<pts>s.png` when capture goes still, so the sharpness harness has a reference frame; 3 unit tests. Not yet exercised on a live screen (display was locked) |
| [x] | 07-M0 measurement harness | | `scripts/text-sharpness` (SSIM + time-to-sharp), `scripts/present-gap.py` (freezes, drop recovery), `scripts/idle-traffic.ps1`; each has a `--selftest` that passes. `idle-traffic.ps1` is unproven until it runs elevated on Windows. |
| [ ] | Baseline numbers recorded | | |

## Stage 1 — spikes

| Status | Spike | Record | Note |
|---|---|---|---|
| [ ] | S1 CGVirtualDisplay | | |
| [ ] | S2 login window agent | | |
| [ ] | S3 uniffi-bindgen-cs | | |
| [ ] | S4 VideoToolbox keyframes | | |
| [ ] | S5 Rust SCStream | | |
| [ ] | N1 Wi-Fi DSCP/WMM | | |
| [ ] | N2 ECN/L4S | | |
| [ ] | P1 Composition Swapchain | | |
| [ ] | P2 HEVC 4:4:4 | | |
| [ ] | P3 encoder slices | | |

## Stage 2 — interim Mac app (01 Part A)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 01-A1 split OynaHostKit | a359504 | `OynaHostKit` library + thin `oyna-host` CLI; `--help`/`--encodetest`/`--selftest` pass |
| [x] | 01-A2 HostPrompter seam | | `HostPrompter` + `CommandLinePrompter`; `swift test --filter HostPrompterTests` (11 tests) |
| [x] | 01-A3 menu-bar app shell | | `xcodebuild` green; app launches, menu bar only, Start/Stop wired to the kit |
| [x] | 01-A4 permissions onboarding | | one-time onboarding window, two preflight probes, `SMAppService` login item, `flock` on the shared identity, file log in `~/Library/Logs/Oyna Host` |
| [~] | 01-A5 pairing / clients / pause / stop UI | | `AppPrompter` windows replace `osascript`; pairing offer window; trusted devices + Revoke; floating banner with Pause/Stop. Rig check still to run: pair Windows both ways, revoke, pause/resume ≤ 300 ms |
| [x] | 01-A6 start at login | | `SMAppService.mainApp` registered by onboarding; verified `.enabled` and a launchd-started host that listens on 5901 |

## Stage 3 — protocol

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 03-M1 crates/protocol | | `oyna-protocol` owns OYN1 framing and golden vectors; `windows-host` re-exports it |

## Stage 4 — host engine (09)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [x] | 09-M1 Windows host on crates/host | | `crates/host` (`oyna-host-engine`) owns admission, the OYN1 session, OYN2/ABR, capabilities and the parameter-set repair behind backend traits; `windows-host` is now `HostArgs` + Windows backends and is unchanged on the wire. 21 engine tests run on macOS and again on the Windows PC (`cargo test --release -p oyna-host-engine -p oyna-windows-host`: 21 + 18 pass), so the extraction is verified on the platform it came from. |
| [~] | 09-M2 ingest + clock | | `crates/host-macos` implements `DisplaySource`/`CaptureHandle`/`HostClock` on ScreenCaptureKit + VideoToolbox behind the `crates/host` traits, with `--list-displays`, `--encodetest`, `--selftest`. 27 unit tests run without a display. On this Mac: `--selftest --seconds 5` gives 137/137 frames and 1 keyframe (Swift: identical), `--encodetest` gives 288 frames / 588523 bytes (same as Swift), and the VBR clips are byte-identical; quality-mode clips differ in one SPS byte. Not yet: input, clipboard, audio, mDNS, keystore, permission probes, the OYN1/OYN2 session wiring, and the engine's `--match-refresh` hook (M3/M4). |
| [ ] | 09-M3 encode | | |
| [ ] | 09-M4 transport | | |
| [ ] | 09-M5 Mac parity | | |
| [ ] | 09-M6 host-ffi | | |
| [ ] | 09-M7 Swift host deleted | | |

## Stage 5 — viewer (03/04)

| Status | Milestone | Commit | Note |
|---|---|---|---|
| [ ] | 03-M2 viewer crate | | |
| [ ] | 03-M3 Tauri on crates/viewer | | |
| [ ] | 03-M4 UniFFI C# | | |
| [ ] | 03-M5..M7 WinUI shell | | |
| [ ] | 03-M8 Velopack | | |

## Mobile clients (parallel, not part of a milestone)

| Status | Item | Note |
|---|---|---|
| [x] | Android debug APK builds | `scripts/build-android-native.sh` + `./gradlew assembleDebug`; JNI symbols now match the renamed Kotlin classes, so the app launches instead of dying on the first surface |
| [~] | Android device TLS | the app already tries a trusted-device session and only falls back to plaintext when the device is not paired; against a device-TLS host that fallback is what produces `InvalidContentType`. Next step is to run the pairing offer with the host window open, not new client code |
| [x] | iOS simulator app builds | `docs/ios-client/build.sh`: module map and receiver symbols now match the Rust ABI |

## Open blockers

- TCC is granted for `dev.oyna.hostapp` (one switch in Device Control and Data
  Access, one in Screen & System Audio Recording); the launchd-started app
  captures, advertises and listens on 5901 with no terminal.
- The Mac's display locks when idle, so any rig run that needs live capture has
  to be done with someone signed in.
- `windows-app/` does not exist yet; WinUI work starts from the plan.
- PC `gh` token invalid; source is synced from this Mac instead of GitHub.

## Session log

### 2026-11-01 (overnight, branch `phase-1`)

Landed and pushed:

- `01-A1` `OynaHostKit` split, `01-A3` menu-bar shell, `01-A4` onboarding +
  start at login + `device.lock` + file log, `01-A6` login item verified.
- `01-A5` implemented: pairing offer window, trusted devices with Revoke, the
  floating session banner, `PauseGate` behind one notice per transition, and
  `AppPrompter` replacing the `osascript` consent dialog. Rig check still open.
- `03-M1` `oyna-protocol` crate with golden vectors (merged).
- `07-M0` measurement harness (SSIM sharpness, present gaps, idle traffic) plus
  `--dump-frame-on-idle` in the kit so the sharpness harness has a reference.
- `09-M1` `crates/host` engine extracted from the Windows host; verified on the
  Windows PC as well as macOS.
- `09-M2` `crates/host-macos` capture + encode backend (ScreenCaptureKit +
  VideoToolbox) behind those traits: `--list-displays`, `--encodetest` and
  `--selftest` work, VBR output is byte-identical to the Swift host, 27 tests
  run without a display. The session path (input, audio, device TLS, the wire
  loop) is M3/M4 and still to come.
- Repo hygiene that was blocking every build: CRLF normalisation, Windows-only
  examples gated out of non-Windows builds, so `cargo test --workspace` is green
  on macOS for the first time.
- Mobile: Android debug APK builds, installs and launches on the Honor (JNI
  symbols had not followed the package rename); iOS simulator app builds
  (module map and receiver symbols had not followed the same rename).

The one thing that needed the owner: the TCC toggle for `dev.oyna.hostapp`,
now granted. The app starts by `launchd`, captures, advertises and listens on
5901 with no terminal, and writes `~/Library/Logs/Oyna Host/host.log`.

## Verification matrix (macOS, 2026-11-01)

| Check | Command | Result |
|---|---|---|
| Rust formatting | `cargo fmt --all -- --check` | pass |
| Rust tests | `cargo test --workspace --exclude oyna-tauri --exclude oyna-e2e-tests` | 32 suites pass |
| Rust lints | `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | pass |
| Swift kit tests | `swift test --package-path macos-host` | 18 pass |
| Menu-bar app | `macos-host/App/build.sh` | build + `codesign --verify --deep --strict` |
| CLI smoke | `--help`, `--encodetest --seconds 2` | pass |
| Live host | launchd launch of `Oyna Host.app` | captures, advertises, listens on 5901 |
| IPC table | `node scripts/check-ipc.mjs` | 45 commands match |
| Android | `./gradlew assembleDebug` + install on Honor | builds, installs, launches |
| iOS | `docs/ios-client/build.sh` | simulator app builds |
| Windows | `cargo test --release -p oyna-host-engine -p oyna-windows-host` on ABUPC | 21 + 18 pass |

Known red, pre-existing, not caused by this branch:

- `cargo clippy --workspace --all-targets` fails in `oyna-tauri` (23 errors:
  imports and variables used only under `cfg(target_os = "windows")`). That
  crate is already excluded from the test gate; the lints need their own pass.
- `cargo test -p oyna-windows-host` on macOS runs zero tests because the whole
  crate is Windows-gated; the Windows PC run above is the real gate.
