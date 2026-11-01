# Phase 1 progress ledger

Updated automatically as milestones land. One line per milestone; the plan file
holds the detail, this file holds the truth about what is done.

Legend: `[ ]` not started · `[~]` in progress · `[x]` done · `[!]` blocked on
hardware or the owner · `[-]` dropped by owner decision.

## Stage 0 — baseline

| Status | Milestone | Commit | Note |
|---|---|---|---|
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
| [x] | 09-M1 Windows host on crates/host | | `crates/host` (`oyna-host-engine`) owns admission, the OYN1 session, OYN2/ABR, capabilities and the parameter-set repair behind backend traits; `windows-host` is now `HostArgs` + Windows backends and is unchanged on the wire. 21 engine tests run on macOS; Windows-only code cross-checks for a Windows target. |
| [~] | 09-M2 ingest + clock | | Plan 09's M2 line landed: `crates/host-macos` (`oyna-host-macos`) implements `DisplaySource`/`CaptureHandle`/`HostClock` on ScreenCaptureKit + VideoToolbox behind the `crates/host` traits, with `oyna-host --list-displays`, `--encodetest`, `--selftest`. 27 unit tests run without a display (AVCC→Annex-B layout, parameter-set repair, `fitSize`, refresh-mode choice). 2560x1440 H.264 capture+encode verified on this Mac: `--selftest --seconds 5` gives captured=137 encoded=137 keyframes=1 (Swift host: 137/137/1), `--encodetest --seconds 2` gives encoded=288 keyframes=1 bytes=588523 (same as Swift) and the VBR clips are byte-identical; quality-mode clips differ in one SPS byte. Not yet: input, clipboard, audio, mDNS, keystore, permission probes and the OYN1/OYN2 session wiring, so the binary refuses to serve a viewer (M3/M4); no `--match-refresh` hook in the engine yet, so it only runs from `--selftest --match-refresh`. |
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
| [~] | Android device TLS | the app reaches the host and the handshake fails (`InvalidContentType`): it still opens the legacy plaintext path. Pairing from Android is the next step |
| [x] | iOS simulator app builds | `docs/ios-client/build.sh`: module map and receiver symbols now match the Rust ABI |

## Open blockers

- TCC (Screen Recording, Accessibility) for a new app bundle needs the owner at
  the keyboard; runtime capture tests run through the CLI host meanwhile.
- `windows-app/` does not exist yet; WinUI work starts from the plan.
- PC `gh` token invalid; source is synced from this Mac instead of GitHub.
