# Orchard Mobile (Android)

A minimal Android presenter for OrchardStream. It connects to the Windows host
over OPV1/TCP, requests HEVC when the device exposes an HEVC decoder (H.264
otherwise), decodes with `MediaCodec` into a `TextureView`, and forwards touch,
wheel, and keyboard input.

The client is Kotlin 2.4.21 with coroutines/Flow and AndroidX. It uses classic
Views rather than Compose because the screen is a single full-screen
`TextureView` plus a MediaCodec surface; Compose would add a composition layer
without helping the video/IME path. The durable architecture for a full mobile
client is still the shared OPV1/OPV2 core described in the handoff notes.

## Build

Requirements:

- JDK 17+ (Android Studio's JBR works: `/Applications/Android Studio.app/Contents/jbr/Contents/Home`)
- Android SDK platform 37.0 (compileSdk 37; targetSdk 36)
- Gradle 9.7.1 (the checked-in wrapper downloads it)
- AGP 9.4.1 and Kotlin 2.4.21

The project uses Kotlin DSL and a version catalog. AGP 9's built-in Kotlin is
disabled (`android.builtInKotlin=false`) and the pre-9 DSL is enabled
(`android.newDsl=false`) so the latest Kotlin Gradle plugin can be used until it
supports AGP 9's new DSL.

```bash
cd android-client
export JAVA_HOME=$(ls -d /Applications/Android*Studio.app/Contents/jbr/Contents/Home)
export ANDROID_HOME=$HOME/Library/Android/sdk
./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

## Run

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity --es host 192.168.1.5
```

The host defaults to `192.168.1.5:5901` when no `host` extra is supplied.
The app retries automatically if the host disconnects.

## Controls

- Tap: left click at the mapped framebuffer coordinate.
- Drag: absolute pointer move with the left button held.
- `REL` / `REL ON`: toggles relative game mode. One-finger drag sends action-4
  deltas (1.75x touch sensitivity); tap is a left click. Two-finger drag still
  sends wheel packets.
- Two-finger drag: wheel scrolling in absolute mode or relative mode.
- `⌨` button: opens the Android IME; committed text, backspace, forward delete,
  and key events are forwarded as X11 keysyms.
- Hardware keyboard (or `adb shell input keyevent`): forwarded as X11 keysyms.
- Back/volume keys are left to Android.

## Verification

- Kotlin build: AGP 9.4.1, Gradle 9.7.1, Kotlin **2.4.21**, AndroidX activity /
  lifecycle / core, and kotlinx-coroutines 1.11.0.
- HEVC verified with a 1280x720@30 `encodetest` clip: the client selected HEVC,
  built the VPS+SPS+PPS CSD, configured MediaCodec, and rendered the color bars.
  The client falls back to H.264 when the device has no HEVC decoder or the host
  negotiates H.264.
- Synthetic OPV1 replay of a 1280x720@30 H.264 `encodetest` clip: the decoded
  color-bar pattern renders in the TextureView; touch arrives as
  `MOUSE x=640 y=360 action=1/2`.
- Real Windows NVENC host at 1440x1080@61 H.264: the live game screen rendered
  (450+ frames decoded), and a center tap moved the host cursor.
- REL mode: a swipe arrived as repeated `action=4` packets with positive x
  deltas and `buttons=1`, followed by a `buttons=0` release; a tap produced
  action-4 down/up. Toggling back to ABS produced action 1/2 at `640,360`.
- IME: tapping `a` produced `KEY 0x0061` down/up; earlier runs verified `v`, `x`,
  and backspace `0xFF08`.
- The frames channel buffers initial access units while the Main dispatcher
  starts the decoder, and the client requests a keyframe after configuring.

Reproduce the synthetic test:

```bash
# On the Mac, generate a test clip and replay it as an OPV1 host.
cd macos-host
.build/release/orchardpane-host --encodetest --seconds 3 --fps 30 --out /tmp/opv-test.h264
cd ..
python3 scripts/mock-opv1-host.py /tmp/opv-test.h264 5901
# HEVC:
python3 scripts/mock-opv1-host.py /tmp/opv-test-hevc.h265 5901 2
```

Then point the Android client at the replay host (`10.0.2.2` for an emulator
with the replay running on the Mac; the host IP for a physical device):

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity --es host 10.0.2.2
```

## Current limits

- TCP media only (no OPV2/UDP).
- H.264 and HEVC are supported; the client selects HEVC only when the device
  exposes an HEVC decoder.
- No audio or clipboard.
- No A/V sync (there is no audio path).
- Relative mode is touch-delta based; a physical mouse or controller is not
  supported yet.
- When moving targetSdk to Android 17 (37), add ACCESS_LOCAL_NETWORK and request it at runtime for LAN access.

