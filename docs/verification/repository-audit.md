# Oyna repository audit

Snapshot on 22 December 2026, local time. Base commit `14572b07` plus tracked edits and untracked source files. This review covers the working tree. File locations refer to that snapshot. No production changes were made.

## Release decision

Hold macOS and Android releases until reset works on both. Also require a clean Android build that reproduces the native libraries and bindings. Treat desktop distribution as a manual process until a candidate has been installed and exercised on each target. A green tag workflow supplies no installer evidence. There is no reason to block unrelated platforms on the unused Mac encoder file.

## Fix first

### 1a. macOS can restore erased identity and trust files — release blocker, reproduced with dummy files

On a migrated Mac, reading the storage inventory can undo the reset immediately.

1. In `macos-host/App/Sources/HostApp/Engine/HostEngineProtocol.swift:103–116`, the directory getter copies `dev.oyna.hostapp/device` to `oyna.abugeek.macos/device` whenever the new directory is missing. It leaves the old copy in place.
2. `ForgetEverything.swift:88–109` deletes the current directory. `StoredDataView.swift:69–76` then refreshes the inventory and announces success. `StoredData.items()` reads the same migrating getter through `ForgetEverything.swift:22–34`.
3. An isolated Swift probe used the actual getter body with a temporary base URL. It seeded dummy identity.sealed and trust.sealed files, resolved the new directory, removed it and confirmed it was absent. Resolving again restored both files byte-for-byte. The test did not access a real identity or establish whether a restored credential could be used.
4. `crates/host-macos/src/keystore.rs:83–105` implements the same copy rule independently and ignores individual file-copy failures. `SessionHistory.swift:20–28` stores peer history separately in `dev.oyna.hostapp/sessions.json`, outside the erased directories.

Move migration out of path lookup. Give both implementations the same durable record of completed migration and intentional reset. Stage and verify copies before switching, surface partial failures, and clear app-owned legacy identity and history on explicit reset. Test legacy-only, both directories present, failed copy and fresh install. Reopen the inventory, restart both host entry points and verify old files and peer history stay absent.

### 1b. Android can confirm an incomplete data wipe — high, confirmed in source

`android-client/app/src/main/res/values/strings.xml:80–83` promises a return to first run. In the Android package `android-client/app/src/main/java/oyna/abugeek/mobile/` the following paths disagree.

- `DeviceCore.kt:261–282` clears five preference files. It omits `oyna_host`, where `HostActivity.kt:148–151` keeps require-pairing, consent and view-only choices. `ScreenHostService.kt:225` reads this store. Someone who previously disabled consent can keep that choice after a reset.
- `HostSessionHistory.kt:15–32,48–51` keeps peer session history in `oyna_host_history` and a cached handle. Reset touches neither. The separate history button in `ThisDevicePage.kt:370` already uses the history API.
- Recursive deletion and preference commit results are discarded. Key deletion errors can be swallowed. `SettingsSheet.kt:208–223` turns a true result into “Everything forgotten” and recreates the activity. Its error state says “Nothing was deleted” even if some steps succeeded.

Stop active writers before clearing, invalidate cached handles, clear host preferences and history, verify key and file removal, and provide a retryable partial-failure state. Test with hosting active, nondefault consent, existing history and an injected deletion failure. Confirm defaults and empty history after process restart. Test cancellation separately. No device wipe was performed during this audit.

### 2. Make clean builds reproducible — high, confirmed dependency gaps

- Required files are untracked. Examples include Android `ComposeCommon.kt` and `SessionControls.kt`, `apple-client-core/Sources/OynaStreamCore/StreamWatchdog.swift` used at `ios-client/Sources/Connection/StreamEngine.swift:21`, and `windows-app/Oyna.WinUI/WindowLayout.cs` used in MainWindow, SessionWindow and OnboardingWindow. A tracked-only patch loses these dependencies and new tests. Review the source and test additions explicitly, then build the exact candidate from an empty checkout. Keep local tooling decisions separate.
- `package.json:7` and `README.md:64` run Gradle directly. Generated UniFFI Kotlin and JNI libraries are absent from Git, and `android-client/app/build.gradle.kts` has no generator step. `TouchPadState.kt:3–6` imports the viewer package. `scripts/build-android-native.sh:28–35` only generates core bindings and splits the native builds. The second invocation risks replacing the JNI-enabled transport library.
- Route every Android entry point through `android-client/build-native.sh:28–52` or its PowerShell twin. Both build three crates together. Remove or delegate the obsolete script. Build without generated caches, inspect arm64 and x86_64 APK contents, then run a connection and controller smoke test on both. Existing debug tests used generated outputs.

### 3. Verify the artifacts users install — high, confirmed coverage gaps

- `.github/workflows/release.yml:1–16` is named “Build & Release Oyna Installers”. Its only job runs Linux Rust tests. `docs/packaging.md:113` promises automated signing and notarization. The manual commands at lines 16–27 remain the available path. Correct the claim immediately. Require a versioned artifact manifest, signature verification, install, update and rollback results before promotion.
- `.github/workflows/ci.yml:10–45` checks Rust and a portable .NET project. `windows-app/Oyna.WinUI.Tests/Oyna.WinUI.Tests.csproj:16–34` links selected files. It cannot catch missing WinUI window dependencies. `.github/workflows/macos-host.yml:5–51` builds the Swift CLI, and its path filters omit host and viewer crates. `package.json:6` also targets that CLI. Add a distinct GUI target via `macos-host/App/build.sh`. Require actual WinUI, Mac GUI, iOS simulator and clean Android builds, plus Apple core and Android UI tests on relevant changes. Keep the CLI job because the GUI bundles the login-window helper (`macos-host/App/project.yml:106–112`).
- `windows-app/scripts/release-windows.ps1:135–196,243–245` checks the WGC worker and resource index inside the build branch. The documented `-SkipBuild` path checks the main executable and FFI DLL but can proceed without `oyna-win-host.exe` or `Oyna.pri`. Validate the same manifest on both paths. Test by withholding each required file from a staging copy. Launch a packaged capture session on Windows.
- Scope the virtual display claim separately. `windows-driver/oyna-idd` has its own build and tests. The release script does not install it. `MainWindow.xaml.cs:2744` handles missing drivers. The November verification record (`docs/verification/phase-3-virtual-display-driver-2026-11-07.md:68–75`) leaves Driver Verifier and HLK evidence open. Require current signed-driver installation and repeated attach/detach evidence before advertising this feature as bundled.

### Check Apple deployment targets before shipping

The unsigned Mac Release link emitted 42 warnings across the app and helper. The existing merged archive contained macOS 27.2 objects linked against a 13.0 minimum (`macos-host/App/project.yml:21`). The iOS simulator link emitted 48 similar warnings for 27.2 against 27.0. Both builds succeeded. Older system compatibility remains unverified. Align deployment targets before building native archives, rebuild from scratch, inspect minimum OS metadata and launch on the oldest supported OS. Verify physical iOS slices separately.

## Correctness and performance work

### 4. Android discovery and screen previews — high priority, confirmed stale state with conditional impact

`NearbyDiscovery.kt:76–90,133–146,185–190` inserts UDP endpoints once. Later replies for the same address and port cannot update the name, identity or login role. There is no UDP expiry. NSD resolution can replace a UDP entry, but UDP-only hosts can remain online after disappearing. Stop clears pending work and retains hosts.

`ConnectActivity.kt:400–461` checks eligibility before a thumbnail request, then stores late results by card ID and publishes cached images without checking eligibility again. `ComposeDevices.kt:190,258–264` draws only the featured card's image, although all eligible cards can trigger requests. This can preserve stale screen content and waste network and decoding work. No cross-user disclosure was reproduced.

Track last-seen time and refresh metadata. Tie previews to the paired identity and discovery generation. Recheck eligibility on completion and display, invalidate on trust or role change, bound cache size, and fetch the displayed preview first. Test UDP-only disappearance, address reuse, a login-window transition and forgetting a device during a delayed fetch. Count requests, retained bitmap bytes and main-thread time as device count rises. Profile the synchronous `DeviceCore.get` before the eligibility loop and full list rebuild per result.

### 5. Windows repeatedly subscribes the same timer — medium, confirmed

`windows-app/Oyna.WinUI/MainWindow.xaml.cs:506–524` reuses a timer with `??=` and appends a Tick handler on every successful preconnect. Stop leaves the handlers attached. After many hovers a tick can issue many redundant native cancellations. Subscribe once at construction. Exercise 100 successful hover/cancel cycles and verify a single native cancellation for the final expiry.

### 6. Mac playback can accumulate work — medium, measurement required

`macos-host/App/Sources/HostApp/ViewerModel.swift:922` feeds `ViewerRenderer.swift:137–154`, which enqueues a closure retaining each encoded frame. `ViewerAudio.swift:24–31,80` queues audio and schedules buffers without tracking completion. No admission bound is visible at these handoffs. A downstream decoder limit cannot bound closures already waiting ahead of it. This is a risk under sustained overload. Actual queue growth was not measured.

Instrument ingress-to-decode age, queued bytes, scheduled audio duration, memory and A/V skew under a slow consumer. Record p95 and p99 and recovery after load ends. If backlog grows, bound admission, recover video at a decodable keyframe and limit audio lead. Avoid dropping arbitrary dependent frames.

## Unfinished migrations and shared policy

| Priority | Evidence | Recommended action |
| --- | --- | --- |
| High before release | The presence requirement in `docs/design/phase-0-core-and-trust.md:119–124` is qualified later at lines 363–368. `crates/core/src/keystore.rs:36–43` makes a headless exception. Interactive adapters can also return success when verification is unavailable. See Android `DeviceCore.kt:85–97`, Apple `CoreDevice.swift:58–80,159,232–246` and `crates/device/src/keystore_windows.rs:315–322`. | Define the supported behavior for protected interactive actions, including wipe, when an OS prompt is unavailable. Distinguish unavailable, denied, verified and deliberately headless outcomes. Prefer deferring sensitive interactive changes until verification is available. Preserve the supported headless approval flow and test each state. This is a policy discrepancy found in source. No unauthorized pairing was demonstrated. |
| High for reproducibility | `README.md:47` advertises Rust 1.80+. `Cargo.toml:31` and `.github/workflows/ci.yml:37–45` specify 1.99.1. None of 20 crate manifests inherit the workspace rust-version. Clippy on 1.95.0 fails at `crates/screen-capture/src/lib.rs:12` on an unknown lint. The exact same command passes on 1.99.1. | Inherit the workspace minimum, align the documented toolchain and pin the lint job. Keep a separate newer-toolchain compatibility check if wanted. |
| Medium | The Android Devices UI uses Compose. `MainActivity.kt:342–350,437–477` retains the intended native video surfaces and Compose overlay. `scripts/pair-and-test-android.py:19–29` still looks for a framework button or “They match”. `PairingSheet.kt:145–169` now has three distinct lifetime choices. `scripts/auto-android-consent.py:8–18` hardcodes a local SDK and uses the namespace as the installed package. The application ID ends in `.android`. | Retire stale scripts or move their assertions to controlled instrumentation fixtures with explicit tier expectations. Keep production consent interactive. No second Devices UI or rollout flag was found. |
| Medium | Three liveness policies remain. Rust `crates/viewer/src/session.rs:67–78` uses a 1.5 s silence window. Android `StreamClient.kt:1710–1712,2122–2124` uses 1 s at startup and 3 s afterward. Apple `StreamWatchdog.swift:14–28` uses 5 s packet silence plus video recovery and pause logic, called from iOS `StreamEngine.swift:433`. | Run the same recorded timelines through all three, including static desktops, backgrounding, display switches and loss. Document intentional platform differences before sharing more logic. A single universal timeout could regress recovery. |
| Medium | Apple compiler warnings include mutation in a concurrent closure at `apple-client-core/Sources/OynaStreamCore/CoreDevice.swift:80` and mixed capture lifetimes in `ios-client/Sources/Connection/ClientSession.swift:728–737`. `StreamSettingsView.swift:9,86`, `StreamPolicy.swift:64` and `VideoPresenter.swift:60` still use deprecated main-screen access. | Use synchronized result ownership, verify cancellation during pairing, isolate simulator-only branches, and derive display characteristics from the presenting scene. Verify external display and rotation behavior. Warnings alone do not establish a race or retention leak. |
| Medium | Desktop release metadata checks agree at 0.3.5. Android declares 0.2 build 1 and iOS 1.0 build 1 (`android-client/app/build.gradle.kts:17–18`, `ios-client/project.yml:21–22`). `README.md:4,18,22` contradicts itself on pairing and makes a general sub-15 ms claim. | Confirm independent mobile versioning and monotonic build numbers against actual distribution history. Describe code comparison and trust choices accurately. Scope any latency claim to measured hardware and settings using `docs/verification/latency-and-fuzz.md`. |

## Dead code, duplicate code and repository size

1. **Remove generated Apple outputs from tracking in a dedicated cleanup.** Of 4,851 tracked paths, 3,326 are under four output locations. The index contains 680 paths in `apple-client-core/build`, 106 in `macos-host/App/build`, 2,531 in `macos-host/App/OynaHostApp.xcodeproj/-Xcc` and 9 in its `-I` subtree. Combined blob sizes per path total 196.2 MiB before compression and deduplication. This measures checkout contents, not network transfer. The build directories already appear in `.gitignore:36–38`. Ignore the stray index directories, preserve project configuration, review regeneration in a clean build and prevent new tracked output. No history rewrite is required.
2. **Remove the orphan encoder.** `crates/host-macos/src/opus.rs` has no module declaration or path inclusion. `crates/host-macos/src/lib.rs:82` re-exports the shared implementation from `crates/host/src/opus.rs`. The legacy file's three tests have counterparts at lines 177, 194 and 228 of the shared file. Keep the independent decoder used in `crates/host-macos/tests/audio_wire.rs`.
3. **Remove two private Mac leftovers.** `macos-host/App/Sources/HostApp/AppPrompter.swift:52` declares an unused nextGeneration field. Lines 310–318 increment generationCounter instead. `HostApp.swift:240` contains an unreferenced, empty refreshBanner method.
4. **Verify dependency candidates before removal.** A Cargo metadata versus Rust identifier scan found 14 direct entries without a textual reference. Ten are in `crates/e2e-tests/Cargo.toml` (bytes, oyna-core, oyna-device, oyna-screen-capture, rand, serde, serde_json, thiserror, tracing and tempfile). The others are tokio in bonjour-discovery, tracing in core-ffi, dev opus-rs in host-ffi and dev opus-decoder in windows-host. Macro expansion, feature unification and platform-specific builds require a removal build per target. These are candidates only.
5. **Preserve intentional duplication.** The transport and COYN2 copies of `oyn2.h` compare byte-for-byte equal. Enforce parity mechanically. The legacy pinned-code implementation in `crates/core/src/session/legacy.rs` still has a consumer in `crates/core-ffi/src/lib.rs:1484`. Define a supported compatibility window before retiring it. The Swift login helper also has a packaging consumer. Removing either solely because a newer implementation exists would be premature.

## Verification and limitations

The audit inventoried tracked and nonignored working files, compared dependencies and entry points, checked Rust module reachability and reviewed workflows and packaging. A first-party scan covered 761 files and 224,890 lines across Rust, Swift, Kotlin, C#, XAML, C++, headers, Python, shell and PowerShell. It used identifier counts and matching sequences of 12 substantive lines to shortlist duplication. It excluded documentation, assets and third-party paths, and skipped tests and benchmarks for duplicate matching. Selected candidates were traced to consumers. This approach cannot prove total dead-code coverage or find every semantic duplicate.

| Check | Result |
| --- | --- |
| Rust format and workspace tests | Passed, 1,314 tests reported across the workspace, zero failures |
| Clippy with warnings denied | Failed on 1.95.0, passed on 1.99.1 |
| Repository invariants and self-test, log check, redactor self-test, Windows string check, 28 token checks, tracked diff whitespace | Passed |
| Apple core Swift package | Passed, 72 + 15 XCTest cases and 87 Swift Testing cases reported by their respective runners |
| iOS simulator Debug and macOS GUI Release | Both built in separate DerivedData directories using existing generated projects, bindings and native inputs, signing disabled. Deployment and concurrency warnings remain |
| Mac installer strict version check | Passed on existing inputs. Signing, notarization and installation were not exercised |
| Windows portable .NET 8 tests | 47 passed in the normal project layout. Relocating output to a temporary directory initially broke seven relative-path fixture lookups. No native WinUI solution or driver build on this Mac |
| Android earlier checks on this working tree | Debug app and instrumentation APKs built, 171 JVM tests and 31 emulator tests passed. Native SurfaceView was observed. No real-host streaming sign-off |

No signed distribution, store submission, production wipe, hardware driver run, fresh native rebuild, fuzz campaign or physical latency measurement was performed. The machine was under heavy competing load. Transport benchmarks were not run and no numerical performance regression is claimed. On an idle runner, compare the fragment and latency quick benches in AGENTS.md against the same toolchain and baseline, then run a hardware stream soak with reconnects and display switches. Transport microbenchmarks alone cannot validate glass-to-glass latency.
