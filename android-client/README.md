# Orchard Mobile (Android)

A full-screen Android presenter for OrchardPane. It negotiates HEVC when the
device exposes an HEVC decoder (H.264 otherwise), decodes with `MediaCodec` into
a `TextureView`, and supports OPV1/TCP with automatic OPV2/UDP media when the
host and network allow it.

The client is Kotlin 2.4.21 with coroutines/Flow and AndroidX. It uses classic
Views rather than Compose because the screen is a single full-screen
`TextureView` plus a MediaCodec surface; Compose would add a composition layer
without helping the video/IME path.

## Features

- HEVC and H.264 decoding with automatic H.264 fallback when a host rejects
  HEVC or its decoder cannot configure the stream.
- OPV2/UDP media through the shared Rust FEC/reorder receiver (JNI), with
  automatic fallback to OPV1/TCP when host-initiated UDP is unreachable.
- Host capabilities (`HostFeatures` JSON): audio, clipboard, displays, and
  adaptive frame-rate support.
- 48 kHz mono/stereo PCM playback from OPV1 type 13 packets and a mute toggle.
- Bidirectional UTF-8 clipboard (type 14 and control 23) with a size limit.
- Display switching (control 22) when the host advertises multiple displays.
- Touch, drag, two-finger scroll, IME text, hardware keyboard, physical mouse
  (hover/move/buttons/wheel), and gamepad sticks/buttons.
- Relative game mode for pointer-locked hosts.
- Automatic reconnect and keyframe recovery.

## Build

Requirements:

- JDK 17+ (Android Studio's JBR works: `/Applications/Android Studio.app/Contents/jbr/Contents/Home`)
- Android SDK platform 37.0 (compileSdk 37; targetSdk 36)
- Gradle 9.7.1 (the checked-in wrapper downloads it)
- AGP 9.4.1 and Kotlin 2.4.21
- Rust + Android NDK 28 and `cargo-ndk` for OPV2/UDP:

```bash
cargo install cargo-ndk --locked
```

The project uses Kotlin DSL and a version catalog. AGP 9's built-in Kotlin is
disabled (`android.builtInKotlin=false`) and the pre-9 DSL is enabled
(`android.newDsl=false`) so the latest Kotlin Gradle plugin can be used until it
supports AGP 9's new DSL.

Build the native transport before the APK (the generated `jniLibs` are not
checked in):

```powershell
# Windows
.\android-client\build-native.ps1
```

```bash
# macOS/Linux
export ANDROID_NDK_HOME="$HOME/Library/Android/sdk/ndk/28.2.13676358"
cargo ndk -t x86_64 -t arm64-v8a \
  -o android-client/app/src/main/jniLibs \
  build -p orchardpane-transport --features android-jni --release
```

Then:

```bash
cd android-client
export JAVA_HOME=$(ls -d /Applications/Android*Studio.app/Contents/jbr/Contents/Home)
export ANDROID_HOME=$HOME/Library/Android/sdk
./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

Without the native transport the app still builds and runs over TCP; the UDP
controls are hidden/disabled and the client stays on OPV1.

## Run

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity \
  --es host 192.168.1.5 --ei port 5901
```

The host defaults to `192.168.1.5:5901`. Optional extras:

| Extra | Type | Default | Meaning |
|---|---|---|---|
| `host` | string | `192.168.1.5` | Host address |
| `port` | int | `5901` | Host TCP port |
| `udp` | boolean | `true` on devices, `false` on emulators | Request OPV2/UDP |
| `h264` | boolean | `false` | Force H.264 instead of HEVC |

The app retries automatically if the host disconnects.

## Controls

- Tap: left click at the mapped framebuffer coordinate.
- Drag: absolute pointer move with the left button held.
- `REL` / `REL ON`: toggles relative game mode. One-finger drag sends action-4
  deltas (1.75x touch sensitivity); tap is a left click. Two-finger drag still
  sends wheel packets.
- Two-finger drag: wheel scrolling in absolute or relative mode.
- `AUD`: mutes/unmutes host audio when the host advertises audio.
- `CLIP`: sends the device clipboard, or fetches the host clipboard. Fetched
  text is copied to the Android clipboard automatically.
- `DISP`: shown when the host advertises multiple displays.
- Keyboard button: opens the Android IME; committed text, backspace, forward
  delete, and key events are forwarded as X11 keysyms.
- Hardware keyboard: forwarded as X11 keysyms.
- Physical mouse: hover/move, primary/secondary/middle buttons, and wheel.
- Gamepad: left stick moves the relative pointer, right stick scrolls, A/B/X
  map to left/right/middle clicks, and D-pad/key events use the keyboard path.
- Back/volume keys are left to Android.

## Verification

- Kotlin build: AGP 9.4.1, Gradle 9.7.1, Kotlin 2.4.21, AndroidX activity /
  lifecycle / core, and kotlinx-coroutines.
- HEVC: 2560x1440@61 against the Windows NVENC host; MediaCodec configured from
  VPS+SPS+PPS and decoded continuously. H.264 remains a working fallback.
- Windows host reconnect: the host caches HEVC parameter sets and re-inserts
  them on reconnects; two consecutive Android sessions decoded at 1440p.
- macOS Swift mock: H.264 video, synthetic 48 kHz stereo audio, clipboard
  fetch (26 bytes), and mock display switching all verified.
- Windows host: UTF-8 clipboard round-trip both directions (`win-clip-123`),
  gamepad A/B arriving as host left/right clicks, and system speech audio
  initializing 48 kHz stereo playback on the device.
- OPV2: the native receiver negotiates UDP (`transport=1`) and falls back
  cleanly to TCP when the emulator NAT cannot receive host-initiated UDP. The
  Rust FEC/reorder core has its own loss/reorder tests.
- Real Windows NVENC host at 1440x1080@61 H.264: 450+ frames decoded and a
  center tap moved the host cursor.
- REL mode: a swipe arrived as repeated `action=4` packets with positive x
  deltas and `buttons=1`, followed by a `buttons=0` release.
- IME: committed text, backspace, forward delete, and key events verified.

### Synthetic mock

```bash
# On the Mac, generate a clip and replay it as an OPV1 host.
cd macos-host
.build/release/orchardpane-host --encodetest --seconds 3 --fps 30 --out /tmp/opv-test.h264
cd ..
python3 scripts/mock-opv1-host.py /tmp/opv-test.h264 --port 5901 --codec h264
# HEVC clip:
python3 scripts/mock-opv1-host.py /tmp/opv-test-hevc.h265 --port 5901 --codec hevc
```

Point the Android client at the replay host (`10.0.2.2` for an emulator with
the replay running on the host; the host LAN IP for a physical device):

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity --es host 10.0.2.2
```

## Current limits

- OPV2/UDP requires a real device or a network where the host can send UDP back
  to the client; the Android emulator's NAT cannot, so the client falls back to
  TCP automatically.
- The Windows host exposes clipboard and system audio but not TLS pairing/auth;
  iOS therefore uses Compatibility mode against it. The macOS host offers the
  paired TLS path.
- Audio is 48 kHz PCM with no A/V clock synchronization; video remains the
  primary latency path.
- External-camera glass-to-glass latency measurement requires physical camera
  positioning; only capture-to-present software timing is automated.
- When moving targetSdk to Android 17 (37), add ACCESS_LOCAL_NETWORK and request
  it at runtime for LAN access.
