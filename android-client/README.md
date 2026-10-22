# Orchard Mobile (Android)

A minimal Android presenter for OrchardStream. It connects to the Windows host
over OPV1/TCP, requests H.264, decodes with `MediaCodec` into a `TextureView`,
and forwards touch as absolute mouse input plus hardware-keyboard keysyms.

This is the first mobile presenter; it is intentionally small and
dependency-free (no AndroidX, no Compose). The shared protocol/transport
extraction described in the handoff notes is still the long-term path for a
full mobile client.

## Build

Requirements:

- JDK 17+ (Android Studio's JBR works: `/Applications/Android Studio.app/Contents/jbr/Contents/Home`)
- Android SDK with platform 35 and build-tools 35.0.0
- Gradle 8.14.3 (the checked-in wrapper downloads it)

```bash
cd android-client
export JAVA_HOME=$(ls -d /Applications/Android*Studio.app/Contents/jbr/Contents/Home)
export ANDROID_HOME=$HOME/Library/Android/sdk
./gradlew :app:assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

## Run

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity -e host 192.168.1.5
```

The host defaults to `192.168.1.5:5901` when no `host` extra is supplied.
The app retries automatically if the host disconnects.

## Controls

- Tap: left click at the mapped framebuffer coordinate.
- Drag: absolute pointer move with the left button held.
- Two-finger drag: wheel scrolling.
- ⌨ button: opens the Android IME; committed text, backspace, and key events
  are forwarded as X11 keysyms.
- Hardware keyboard (or `adb shell input keyevent`): forwarded as X11 keysyms.
- Back/volume keys are left to Android.

## Verification

- Verified against a synthetic OPV1 host replaying a 1280x720@30 H.264
  `encodetest` clip: the decoded test pattern renders in the TextureView and
  touch/key packets arrive as `MOUSE x=640 y=360 action=1`, move events, and
  `KEY 0x0061`.
- Verified against the real Windows NVENC host at 1440x1080@61 H.264: the
  live Windows game screen rendered in the TextureView (450+ frames decoded),
  and a center tap moved the host cursor to the mapped framebuffer center. The
  client requests 61 fps so the Windows host takes the verified DXGI capture
  path; the <=60 fps WGC host path is separately supervised and tested.
- The first keyframe is fed from the reader thread as soon as the ACK arrives,
  before the UI thread can start the decoder. This preserves SPS/PPS on hosts
  that only send parameter sets on the initial IDR.
- The soft keyboard was verified through the Android IME: tapping `a`, `v`,
  `x`, then backspace produced `KEY 0x0061`, `0x0076`, `0x0078`, and `0xFF08`
  in the mock host.

Reproduce the synthetic test:

```bash
# On the Mac, generate a test clip and replay it as an OPV1 host.
cd macos-host
.build/release/orchardpane-host --encodetest --seconds 3 --fps 30 --out /tmp/opv-test.h264
cd ..
python3 scripts/mock-opv1-host.py /tmp/opv-test.h264 5901
```

Then point the Android client at the replay host (`10.0.2.2` for an emulator
with the replay running on the Mac; the host IP for a physical device):

```bash
adb shell am start -n dev.orchardpane.mobile/.MainActivity -e host 10.0.2.2
```

## Current limits

- TCP media only (no OPV2/UDP).
- H.264 only; HEVC can be added by changing the hello codec and MediaCodec MIME.
- No relative game mode, audio, or clipboard.
- No A/V sync (there is no audio path).
