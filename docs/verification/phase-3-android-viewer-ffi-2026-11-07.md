# Phase 3 Android viewer FFI and controllers: 03-M5 (Android half) and 05-M3

Date: 2026-11-07. Branch: `phase-3-foundations` off `master` (`d9b9b12d`).

Scope: the Android half of 03-M5 — the shared viewer logic reachable from Kotlin
through JNI — and 05-M3, the Android controller layer that uses it. The Mac
viewer half of 05-M2 and the WinUI half of 05-M4 were already done.

## What was verified, and how

| Check | Where | Result |
|---|---|---|
| `cargo fmt --all -- --check` | Mac mini (macOS 27.2, arm64) | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | Mac mini | clean |
| `cargo test --workspace --exclude oyna-tauri` | Mac mini | 1058 tests, 0 failures |
| `npm run check:ipc` | Mac mini | 49 commands checked, 50 defined |
| `./android-client/build-native.sh` | Mac mini | three `.so` per ABI, both Kotlin bindings generated |
| `./gradlew assembleDebug` | Mac mini, JDK from Android Studio | `BUILD SUCCESSFUL` |
| `./gradlew testDebugUnitTest` | Mac mini | 55 tests, 0 failures |
| `./gradlew connectedDebugAndroidTest` | TFY-LX1, Android 13 | **7 tests, 0 failures** |
| `./gradlew lintDebug` | Mac mini | 9 errors, all pre-existing (6 UniFFI `Cleaner` `NewApi`, 3 `MissingTranslation`); none in the new code |
| `adb install` + launch `ConnectActivity` | TFY-LX1 | installs, starts, no crash |
| `cargo clippy --workspace --exclude oyna-tauri --all-targets -- -D warnings` | rig `win-pc` (Windows 11, RTX 5070) | clean |
| `cargo test --workspace --exclude oyna-tauri` | rig `win-pc` | 968 tests, 0 failures |
| `dotnet build` | rig `win-pc`, `windows-app` | 0 warnings, 0 errors |

The rig's `master` stayed at `c4d5038a`; the run used a detached worktree at
`5387ad2f`.

**Not verified: the plan's hardware pass.** 05-M3 asks for an Xbox pad and a
PlayStation pad on the phone, with rumble and the old mouse mode behind the
setting. `adb shell dumpsys input` listed no gamepad during this session, so
that pass is still owed. Everything below it — the mapping, the frames, the
scheduler, the rumble ttl, the JNI boundary — is covered by the instrumented
tests, which run on the device against the real `.so`.

## What the instrumented tests pin

`android-client/app/src/androidTest/java/oyna/abugeek/mobile/ViewerFfiTest.kt`,
seven tests. They run on the phone because the Rust library is an Android
`.so`: a JVM test would only prove the bindings compile, not that the symbols
resolve and the frames come back.

| Test | What it proves |
|---|---|
| `attachReturnsAPadAttachFrame` | `PadSessionHandle.attach` crosses JNI and returns a real `OYN1` type-38 frame |
| `aSecondAttachForTheSamePadSendsNothing` | the host never sees a second attach for a pad it knows |
| `detachReturnsAPadDetachFrame` | type 39, and a duplicate detach sends nothing |
| `aReportBecomesAGamepadFrame` | a `RawPadReport` becomes a type-16 frame on the wire |
| `aReportForAnUnattachedPadIsDropped` | a report for an unknown pad never reaches the wire |
| `theMapperSwapsASwitchPadsFaceButtons` | a Switch pad's bottom button arrives as B and leaves as A, through the Kotlin bindings |
| `rumbleIsDrivenAndExpires` | a level is driven once, a repeat is not re-driven, and the ttl ends the motors |

## What changed

### The build

- **`android-client/build-native.sh`** is new: the macOS/Linux twin of
  `build-native.ps1`. It discovers the NDK, runs `cargo ndk` for
  `oyna-transport`, `oyna-core-ffi` and `oyna-viewer-ffi`, then generates the
  Kotlin bindings for both UniFFI crates. The host dylib name is derived from
  `uname` (`liboyna_core_ffi.dylib` on macOS, `.dll` on Windows, `.so`
  elsewhere), which is the one thing the two scripts cannot share.
- **`build-native.ps1`** gained `oyna-viewer-ffi`, so the Windows path stays in
  step.
- `jniLibs/` and `java/uniffi/` are generated and already gitignored.

### The app

- **`ControllerInput.kt`** is new and is the Android half of 05-M3. It reads
  `InputDevice`, fills a `GamepadReading`, and hands the report to the Rust
  `PadSessionHandle`. It owns the hot-plug listener, the 10 ms pump, the pad
  index allocator and the vibrator.
- **`StreamClient`** gained the pad packet types (38–41), `sendFrame` for a
  complete frame the Rust side built, and `onRumble` / `onPadAssign` for the
  host's commands. `Packet` gained a `raw` field so a pre-framed packet is
  written as-is instead of being re-framed.
- **`MainActivity`** creates the pad layer when a session starts, stops it when
  the session ends, and gives it first refusal on pad events.
- **`ControllerMouseMode`** is the "Use controller as mouse" setting 05-M3 asks
  for, with a row in Settings and strings in all four locales. Off by default:
  the old pad-as-mouse behaviour now only runs when it is on.
- `AndroidManifest.xml` gained `VIBRATE`, which rumble needs.

## Design notes worth keeping

- **The Android layer is deliberately thin.** It reads `InputDevice`, fills a
  `GamepadReading`, and hands it over. The deadzone, the trigger threshold, the
  Nintendo swap, the keep-alive and the rumble ttl are all Rust. This is the
  same shape as the Apple layer, which is the point: one mapping, three
  languages, no fourth copy.
- **Android labels the face buttons by position, like Apple.** `KEYCODE_BUTTON_A`
  is always the bottom button, so a Switch pad's bottom button arrives as A. The
  adapter reports it as B and the mapper swaps it back, which keeps the Nintendo
  rule in one place.
- **Android's Y axes point down.** The adapter negates `AXIS_Y` and `AXIS_RZ`
  before the report crosses the FFI, because the mapper wants Y up. This is the
  one place the platform's convention leaks in, and it is one line.
- **Triggers have two shapes.** Modern pads report `AXIS_LTRIGGER`/`AXIS_RTRIGGER`
  as `0...1`; older ones put them on `AXIS_Z`/`AXIS_RZ` as `-1...1`. The adapter
  checks `motionRanges` for the modern axis and rescales the fallback rather
  than clamping it, so a half-pulled trigger is not read as fully pulled.
- **One motor, not two.** Android exposes a single vibrator per pad, so the two
  levels the host sends are folded into one: the larger is what a person feels.
  The wire keeps both because the host does not know what the viewer has.
- **No player LEDs.** Android has no API for them, so `applyAssign` only logs.
  The refusal case is still worth logging, because it is the only signal a
  person gets that the fifth controller did not get in.
- **The pad-as-mouse path is now a setting, not a fallback.** Before, a pad
  always drove the cursor. Now it plays the game unless the person asks
  otherwise, which is what the plan wanted and what a pad plugged into a phone
  is for.

## Still open

- **The hardware pass.** An Xbox pad and a PlayStation pad on the phone: game
  input, rumble, two pads at once, and the mouse-mode toggle.
- **05-M5 (gyro aiming).** The gyro mapper is already in `crates/viewer` and on
  the FFI; what is missing is the settings UI and the per-platform sensor
  plumbing. Android's `InputDevice` sensors on API 31+ are the source.
- **06-M2 (Android on-screen gamepad).** Now unblocked: the layout schema and
  the FFI are done, and this session proved the Kotlin side of the FFI works.
- **The UDP input path for the Android viewer.** Until it exists, pad snapshots
  go out on TCP as the legacy 13-byte `gamepad` frames, which carry 8-bit
  triggers and drop the Guide, Share and paddle bits.
