# Oyna (Android)

A full-screen Android presenter for Oyna. It decodes with `MediaCodec`
into a `SurfaceView` (or an optional `TextureView` for A/B testing), and
supports OYN1/TCP with automatic OYN2/UDP media when the host and network allow
it. Hosts that expose a pairing code can be connected with pinned TLS 1.3.

Fresh installs use **automatic quality**. The shared Rust policy chooses
resolution, frame rate, codec, and bitrate from runtime MediaCodec, display,
thermal, and presentation measurements. On the Honor test device, `Balanced`
starts at **1080p60, H.264, CQ 84, 8 Mbps ceiling**; the host spends only the
bits the scene needs. H.264 remains the automatic codec because the measured
matrix found it the best quality-per-bit default; HEVC is still available in
**Stream quality** or with `--ez h264 false` when manual quality is enabled.
AV1 is a manual choice (`--es codec av1`, or the AV1 row in **Stream quality**):
it is never selected by automatic quality until the reported
bits-per-quality gap against HEVC is closed.

The client uses Kotlin 2.4.21 with coroutines/Flow and AndroidX. Jetpack
Compose renders navigation, onboarding, device management, settings, pairing,
consent and session controls. MediaCodec still decodes straight to a native
`SurfaceView` or optional `TextureView`. The transparent Compose overlay draws
the gamepad separately. Native input targets handle multitouch, TalkBack
virtual controls, pointer capture and the remote keyboard connection.

## App shape

The layout is the one every Oyna app shares (`docs/design/native-experience.md`
§4). **Devices** (`ConnectActivity`) lists My Devices, Saved and Nearby. Tap a
card to open it or a nearby one to add it; both screens compare a code. ⋯ on a
card, or touch and hold, has Send files, Rename, Access and Remove. **+** holds
every way to add a device: scan its code, Nearby, Help someone once, Open by
address, and Show my code. The **Session** runs in `MainActivity`. **This
phone** (`ThisDevicePage`) has the share switch, who is watching now, both
device lists and recent sessions. **Settings** (`SettingsSheet`) is the third
tab. Settings → About → Show technical details adds Sharing options
(`HostActivity`), and in sessions the pairing row and the technical status line.

Adding a device (F2) uses `PairingSheet`, a bottom sheet with the six digits
and four emblems, in both directions: in the session when this phone adds a
device, and over This phone when a device adds this phone. "Can't see the
other screen?" offers typing the other code or showing this one. When someone
asks for one-off access (F5), `ConsentActivity` opens full screen if Oyna is on
screen, otherwise a heads-up notification opens it; "Allow control too"
appears after 10 seconds and no answer refuses after 25. The sharing
notification has Pause (viewers keep the last picture, input is ignored) and
Stop.

## Features

- H.264, HEVC, and AV1 decoding through MediaCodec. H.264 is the automatic
  default at high resolution; HEVC and AV1 are optional. AV1 uses the
  sequence-header OBU carried in each keyframe, so no generated
  `AV1CodecConfigurationRecord` is required. A rejected decoder automatically
  steps down the codec ladder (AV1 -> HEVC -> H.264) and then the resolution
  ladder (1440p -> 1080p -> 720p) instead of retrying keyframes on a black
  screen.
- Automatic quality through the same `oyna-policy` Rust crate as iOS:
  `Saver / Balanced / Quality / Latency`, runtime MediaCodec and display
  capabilities, presentation/drop/queue/thermal feedback, live fps and bitrate
  changes, and a controlled session restart for resolution or codec changes.
  Manual resolution, frame rate, CQ, codec, bitrate, and playout controls remain
  available when Automatic quality is off.
- Stream quality dialog: an Automatic switch and profile picker at the top,
  then the manual 540p/720p/1080p/1440p controls (filtered by the hardware
  decoder's supported size), frame rates derived from the active display's
  native modes (30/60 on a 60 Hz panel, up to the panel maximum, 240 fps
  ceiling), bitrate ceiling, CQ 60/72/84/92, codec, and a latency vs.
  smoothness playout profile (70/150/300 ms). Choices are persisted; intent
  extras override them for test runs.
- On-device diagnostics: long-press the status text (or pass `showStats`) to
  toggle a compact live HUD with source/target fps, arrival/presentation
  counts, stutters, bitrate, gap/queue/decode latency, jitter buffer, audio
  queue/target, decoder queue, and UDP/NACK counters. Tap the HUD to hide it; long-press it to copy
  the current snapshot to the clipboard.
- Changing only the frame rate and/or bitrate ceiling applies live through host
  controls 3 and 2; resolution, CQ, codec, or latency-profile changes still
  restart the media session. A frame-rate change also updates the playout clock,
  SurfaceFlinger cadence, telemetry target, and the next handshake, so a later
  recovery keeps the new rate.
- Adaptive FPS sheds 60/90/120 fps to 30 while the device is in power-save,
  reports severe thermal status, or the UDP receiver sees real repair pressure
  (enough NACKs and <95% completed frames, not a source-limited screen). It
  restores the configured rate when the constraint clears.
- OYN2/UDP media through the shared Rust FEC/reorder receiver (JNI), with
  automatic fallback to OYN1/TCP when host-initiated UDP is unreachable.
- UDP liveness recovery: the host sends an idle OYN2 heartbeat, and the client
  re-runs the handshake after three seconds without any datagram. Three
  consecutive failures fall back to TCP; a default-network change (Wi-Fi to
  cellular, VPN, or a new access point) re-enables UDP and renegotiates.
- Pointer moves coalesce to the newest position, while left-stick motion and
  right-stick wheel deltas accumulate. A TCP retransmission burst therefore
  cannot replay minutes of stale input after the link recovers.
- Audio is polled ahead of video/control on the host writer queue. Windows host
  audio PTS advances by captured sample count rather than drain time, so a
  multi-buffer wake does not collapse timestamps and trigger client-side drops.
  The client audio writer lead follows the latency profile (60/90/120 ms), and
  the HUD reports queued audio (`aq`) and target lead (`at`) so A/V buffer
  growth is visible without guessing.
- Optional pinned TLS 1.3 pairing (`TLS` / `TLS ON`): certificate pin plus
  `OPA1` token, with AES-256-GCM authenticated OYN2 when the host supports it.
- Trusted-device pairing through the shared core: the app and the host show the
  same six digits and four-slot emblem, both people confirm, and later sessions
  use mutual TLS with no code. The compare dialog is opened from the `TLS`
  dialog with **Pair this device**; the host must have an offer open. Sessions
  and their media keys come from `oyna-core` through UniFFI, because
  `SSLSocket` exposes no TLS exporter. Hosts without device pairing use the
  long code. There is no plaintext transport: a host that offers neither is
  refused with "This host is running an old, insecure version. Update it."
- Introductions and revocations travel over device sessions as signed OYN1 type
  17 packets. **Trusted devices / revoke** in the TLS dialog lists the group,
  shows devices added by another device, and can revoke one; the record reaches
  the other devices on their next session.
- Host capabilities (`HostFeatures` JSON): audio, clipboard, displays, and
  adaptive frame-rate support.
- 48 kHz mono/stereo PCM playback from OYN1 type 13 packets and a mute toggle.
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
- Rust + Android NDK 28 and `cargo-ndk` for OYN2/UDP and the shared core:

```bash
cargo install cargo-ndk --locked
```

The project uses Kotlin DSL and a version catalog. AGP 9's built-in Kotlin is
disabled (`android.builtInKotlin=false`) and the pre-9 DSL is enabled
(`android.newDsl=false`) so the latest Kotlin Gradle plugin can be used until it
supports AGP 9's new DSL.

Build the native transport, the core library and the generated UniFFI Kotlin
bridge before the APK (the generated `jniLibs` and `uniffi/` sources are not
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
  build -p oyna-transport --features android-jni --release
cargo ndk -t x86_64 -t arm64-v8a \
  -o android-client/app/src/main/jniLibs \
  build -p oyna-core-ffi --release
cargo build -p oyna-core-ffi
cargo run -p oyna-core-ffi --features bindgen --bin uniffi-bindgen -- \
  generate --library target/debug/liboyna_core_ffi.dylib \
  --language kotlin --out-dir android-client/app/src/main/java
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
controls are hidden/disabled and the client stays on OYN1.

## Run

```bash
adb shell am start -n dev.oyna.mobile/.MainActivity \
  --es host <HOST_IP> --ei port 5901
```

Pass the host's address in `host`; without it the app tries `127.0.0.1:5901`. Optional extras:

| Extra | Type | Default | Meaning |
|---|---|---|---|
| `host` | string | `127.0.0.1` | Host address |
| `port` | int | `5901` | Host TCP port |
| `udp` | boolean | `true` on devices, `false` on emulators | Request OYN2/UDP |
| `codec` | string | persisted, `h264` | Manual codec: `h264`, `hevc`, or `av1` |
| `h264` | boolean | `true` | Legacy manual-mode codec switch; `false` selects HEVC |
| `automaticQuality` | boolean | `true` | Let the shared policy choose the mode |
| `intent` | string | `balanced` | `saver`, `balanced`, `quality`, or `latency`; keeps automatic quality on |
| `width` / `height` | int | `1920` / `1080` | Manual requested capture size; one alone keeps 16:9 |
| `fps` | int | `60` | Requested maximum frame rate (1..240; normal UI is capped to the active display) |
| `bitrate` | int | `8000` | Bitrate ceiling in kbps |
| `quality` | int | `84` | Constant-quality target (50..95) |
| `maxJitterMs` | int | `150` | Playout jitter ceiling (60..400); lower is snappier, higher absorbs longer stalls |
| `showStats` | boolean | `false` | Show the live diagnostics HUD at launch |
| `pairing` / `pairingCode` | string | unset | Base64 host pairing code; enables pinned TLS 1.3 |

The app retries automatically if the host disconnects.

### Stream quality

The toolbar button opens the quality dialog. **Automatic quality** is on by
default and exposes four profiles: `Saver` minimizes data, `Balanced` keeps text
sharp, `Quality` spends more on detail, and `Latency` keeps frame rate over
resolution. The shared policy starts at the profile's safe mode, applies fps and
bitrate changes live through host controls 2 and 3, and restarts the session at
the chosen mode when resolution or codec changes.

Manual controls are enabled only when Automatic quality is off. The bitrate is a
ceiling, not a target: a mostly black or static screen uses far less, while
motion can spend up to the ceiling. CQ is the main perceptual-quality control;
CQ 84 was the best balance on the 2.4 GHz Honor test, using about 2.6 Mbps at
1080p60. The host also uses receiver reports to lower bitrate and resolution when
a link degrades. Use 720p or 540p and a 2-4 Mbps ceiling on a congested 2.4 GHz
link.

The latency profile controls the adaptive playout buffer, not the encoder. On a
clean link **Low latency (70 ms)** starts near 20 ms of playout delay and gives
the snappiest input response; **Balanced (150 ms)** is the default; **Smooth
(300 ms)** gives the clock more room to absorb a 2.4 GHz/Bluetooth stall before
frames miss a refresh. The profile is persisted and shown as `JB...ms` in the
quality summary.

The client also adapts to a source that produces fewer frames than the target.
The HUD shows `src` next to `target`; when the measured source is genuinely
slower, the playout quantum and stutter threshold follow its cadence instead
of treating every held frame as a 60 fps miss. `src` is derived from PTS, so a
static desktop with no packet loss is distinguished from network loss. If the
source catches up, or the host restarts with a new PTS base, both values and
the telemetry/audio timelines reset automatically.

Resolution choices are filtered by the selected codec's decoder capabilities,
not by an app limit. H.264 and HEVC use **hardware** decoders. AV1 manual mode
also accepts a software decoder, because many devices expose only
`c2.android.av1-dav1d.decoder`; expect it to be usable at 720p but not at
1080p60. The Honor reports `size-range = 128x128-1920x1088` for both hardware
H.264 and HEVC, and 1440p30 fails exactly like 1440p60. Software H.264/HEVC
decoders advertise 1440p but measure only 8-12 fps at 1080p, so they are not a
usable fallback for those codecs. The dialog therefore shows 540p/720p/1080p on
this phone; a device with a larger hardware decoder will show 1440p
automatically. The decoder is selected from codecs that advertise the
requested size, not from the platform's default choice. A saved 1440p profile
or test extra still falls back gracefully. A 1440p desktop captured by the host
and downscaled to a 1080p stream keeps the high-quality resampling without a
1440p decode.

Frame-rate choices come from the active display's native modes plus 30/60 and
its current rate. A 60 Hz phone offers 30/60, a 90 Hz phone offers 90, and a
144 Hz phone offers 144 rather than a fixed 120 cap. Persisted values are
clamped at launch; command-line extras remain a diagnostic override. See
[`docs/verification/quality-matrix-2026-10-25.md`](../docs/verification/quality-matrix-2026-10-25.md).

The app requests the stream cadence through `Surface.setFrameRate` and, on
Android 15+, votes with `View.requestedFrameRate` for adaptive refresh rate.
A panel mode change is ultimately an OEM policy: this Honor on Android 13 with
Screen refresh rate set to **Auto** ignored `preferredRefreshRate`,
`preferredDisplayModeId`, `Surface.setFrameRate` (including
`CHANGE_FRAME_RATE_ALWAYS`), and an `appCategory="game"` hint, staying at 60 Hz.
Selecting the vendor **High** mode is the only path that activated 90 Hz. The
app does not try to write secure/vendor settings or use root/Shizuku hacks; on
devices whose OEM honours the request, the same standard APIs can switch modes
without any system-settings trip.

### UDP liveness and recovery

A current host advertises `"heartbeat": true` in its capabilities packet and
sends an OYN2 ping every second, even when the screen is static. The client
treats **any** datagram as liveness and schedules recovery after three seconds
of silence:

1. attempts 1-2: close the session and re-run the hello with a fresh UDP port
   and session id, so the host rebuilds its sender and NAT mapping;
2. attempt 3: keep working over OYN1/TCP instead of reconnecting forever;
3. a `ConnectivityManager` default-network change resets the budget and tries
   UDP again.

For the Wi-Fi and access-point tests, run with logcat filtered to
`Oyna` and watch for `UDP stalled`, `renegotiating`, and
`fallback=true`. Older hosts that do not advertise a heartbeat keep the
previous three-second "no datagram at all" probe and never trip this timeout
while video is flowing.

### Audio under load

The Android log reports `played`, `late`, `overflow`, and the rolling drop
percentage once per 200 buffers. During motion the target is under 1% dropped
audio. The 250 ms late-drop threshold exists because `WRITE_LEAD_NS` already
buffers 120 ms ahead; the previous 80 ms threshold left only about 40 ms of
jitter headroom. The Windows host also prioritizes its audio writer queue over
video/control packets on TCP.

For a paired session, pass the code without saving it to the device:

```bash
adb shell am start -n dev.oyna.mobile/.MainActivity \
  --es host <HOST_IP> --ei port 5901 --es pairing "$PAIRING_CODE"
```

The code stays in memory. The `TLS` button opens a paste/apply/clear dialog;
`TLS ON` means the current session is paired. Paired sessions force TCP and
never downgrade to plaintext if the certificate pin or token is wrong.

## Controls

- Tap: left click at the mapped framebuffer coordinate.
- Drag: absolute pointer move with the left button held.
- `REL` / `REL ON`: toggles relative game mode. One-finger drag sends action-4
  deltas (1.75x touch sensitivity); tap is a left click. Two-finger drag still
  sends wheel packets.
- `1080p` (or the current height): opens stream quality (resolution, frame
  rate, bitrate ceiling, CQ, codec). Applying reconnects with the new
  negotiation.
- Two-finger drag: wheel scrolling in absolute or relative mode.
- `TLS` / `TLS ON`: opens the pinned TLS pairing dialog. Applying a valid
  Base64 code reconnects over TLS and enables authenticated OYN2 if the host
  advertises it. Clearing it returns to the trusted-device session. The app
  never falls back to plaintext; a host that offers no encrypted transport is
  refused with "This host is running an old, insecure version. Update it."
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

## Trace replay

The policy crate ships a replay tool and cross-platform traces. It reads a JSON
sequence of capabilities and one-second measurements, then prints every mode
change with its reason. Apple and Android traces run through the same decision
code; the Android trace supplies the platform's asynchronous measurements
(decode percentiles at zero, presentation cadence and queue depth as pressure),
while the Apple trace supplies synchronous VideoToolbox decode percentiles.

```sh
# Both platforms hold 1080p60 with clean measurements.
cargo run -p oyna-policy --example replay -- \
  crates/stream-policy/traces/balanced-1080p60.json

# Both platforms halve the frame rate on sustained presentation lag.
cargo run -p oyna-policy --example replay -- \
  crates/stream-policy/traces/lag-1080p60.json

# Five minutes on real 2.4 GHz channel 11 while a 200 MB TCP download
# contends for the same airtime.
cargo run -p oyna-policy --example replay -- \
  crates/stream-policy/traces/android-2.4ghz-loss.json
```

The traces live under `crates/stream-policy/traces/`. `scripts/android-policy-trace.py`
turns an `adb logcat -v time -s OynaStats Oyna` capture into the
same JSON format, so a new loss run can be replayed without hand editing.

The 2.4 GHz loss trace starts at 1080p60, steps to 1080p30 within the first
seconds of contention, then walks 720p60 -> 540p60 -> 720p30 -> 540p30 as the
airtime collapses. It recovers to 720p30 near the end of the run. Replaying the
captured samples reproduces the same sequence within a few seconds.

## Verification

- Kotlin build: AGP 9.4.1, Gradle 9.7.1, Kotlin 2.4.21, AndroidX activity /
  lifecycle / core, and kotlinx-coroutines.
- Real Honor TFY-LX1, automatic `Balanced`, Windows NVENC host, 26 October 2026:
  policy start `1920x1080@60 H.264 CQ84 8000kbps`; 60 arrived / 60 presented
  fps, 0 stutters, 0 drops, 1 queued decoder frame, `policy ... · hold`.
  The HUD's `dlat` is now MediaCodec feed-to-output time; the playout delay is
  reported separately as `a2r`.
- Cross-platform trace replay: the Balanced trace holds 1080p60 on both the
  iPad (HEVC, synchronous VideoToolbox) and Honor (H.264, pipelined MediaCodec);
  the lag trace steps both to 1080p30 at the same 3-second threshold.
- Performance pass: reusable playout percentile scratch buffer, reusable UDP
  `DatagramPacket`, and a static-content-safe host ABR. See
  [`docs/verification/performance-optimizations-2026-10-25.md`](../docs/verification/performance-optimizations-2026-10-25.md).
- HEVC 2560x1440@61 against the Windows NVENC host on a device/emulator whose
  decoder supports that size; MediaCodec configured from VPS+SPS+PPS and decoded
  continuously. H.264 remains a working fallback.
- AV1 1280x720@30 against the Windows NVENC host (RTX 40-series, NVENC reports
  `av1=true`) on the Pixel_10a emulator: the client offered a one-bit AV1 mask
  (`mask=0x4`), the host selected AV1, `c2.android.av1-dav1d.decoder` configured
  from the in-band sequence header, and a screenshot matched the H.264 session
  (mean absolute pixel difference 2.3/255). At 1920x1080@60 the software decoder
  stalls after configuring; that is a decoder-throughput limit, not a framing
  failure. AV1 remains manual-only until rate control is tuned.
- Real Honor TFY-LX1, 2.4 GHz channel 11, 1080p60 H.264 CQ 84: 60 fps
  arrived/decoded/presented, 2.6 Mbps p50, 1-2 queued decoder frames, ~141 ms
  barcode latency. Both hardware decoders stop at 1920x1088; 1440p is filtered
  from the dialog and saved/extras fall back to 1080p. See
  [`docs/verification/quality-matrix-2026-10-25.md`](../docs/verification/quality-matrix-2026-10-25.md).
- Real Honor 90 Hz panel: vendor **Auto** refresh kept the active mode at 60;
  **High** plus a screen cycle activated 90. A 720p90 H.264 replay then held
  90 arrived / 91 decoded / 90 presented fps with 0 stutters p50 and 3/8 queued
  decoder frames. 120 fps cannot be presented on this panel.
- Windows host reconnect: the host caches HEVC parameter sets and re-inserts
  them on reconnects; two consecutive Android sessions decoded at 1440p.
- macOS Swift mock: H.264 video, synthetic 48 kHz stereo audio, clipboard
  fetch (26 bytes), and mock display switching all verified.
- Windows host: UTF-8 clipboard round-trip both directions (`win-clip-123`),
  gamepad A/B arriving as host left/right clicks, and system speech audio
  initializing 48 kHz stereo playback on the device.
- Wi-Fi UDP + controller: relative left-stick motion and right-stick wheel
  deltas now accumulate in the outbound queue while absolute pointer moves
  coalesce, so a retransmission burst cannot replay stale input. The physical
  left-stick-hold and right-stick-scroll pass over the 2.4 GHz phone link still
  needs to be repeated on hardware after installing this build.
- Windows pinned TLS host: the Pixel_10a emulator logged
  `OPA1 pairing authenticated`, displayed `TLS ON`, decoded H.264 2560x1440@60
  continuously, and received audio/clipboard capabilities. With `udp=true` it
  creates an authenticated Rust receiver, requests OYN2, and cleanly falls back
  to TLS/TCP when the emulator NAT cannot deliver host datagrams. A wrong code
  was rejected with `CertificateException: pairing certificate pin mismatch`;
  the host logged `received fatal alert: CertificateUnknown`.
- Windows device host, real Honor TFY-LX1, 31 October 2026: paired through the
  shared core (`849 182`), reconnected with mutual TLS, and decoded
  **authenticated OYN2 UDP** at 1080p60 with `udp dgram=1035 nack=0` and 0
  dropped frames. The phone then showed an introduced device as "added by a
  device", applied a revocation from the host, and revoking an introduced device
  on the phone removed it from the host's store on the next session.
- Legacy unpaired regression: the same emulator connected without a pairing
  code, negotiated no TLS, and decoded H.264 2560x1440@60 over TCP with audio
  and clipboard capabilities intact.
- OYN2: the native receiver negotiates UDP (`transport=1`) and falls back
  cleanly to TCP when the emulator NAT cannot receive host-initiated UDP. The
  Rust FEC/reorder core has its own loss/reorder tests.
- Real Windows NVENC host at 1440x1080@61 H.264: 450+ frames decoded and a
  center tap moved the host cursor.
- REL mode: a swipe arrived as repeated `action=4` packets with positive x
  deltas and `buttons=1`, followed by a `buttons=0` release.
- IME: committed text, backspace, forward delete, and key events verified.

### Synthetic mock

```bash
# On the Mac, generate a clip and replay it as an OYN1 host.
cd macos-host
.build/release/oyna-host --encodetest --seconds 3 --fps 30 --out /tmp/opv-test.h264
cd ..
python3 scripts/mock-oyn1-host.py /tmp/opv-test.h264 --port 5901 --codec h264
# HEVC clip:
python3 scripts/mock-oyn1-host.py /tmp/opv-test-hevc.h265 --port 5901 --codec hevc
```

Point the Android client at the replay host (`10.0.2.2` for an emulator with
the replay running on the host; the host LAN IP for a physical device):

```bash
adb shell am start -n dev.oyna.mobile/.MainActivity --es host 10.0.2.2
```

## Current limits

- AV1 is manual-only. Automatic quality still offers only H.264 and HEVC; the
  host's AV1 rate control is not yet tuned to the same quality-per-bit target.
  AV1 also needs a hardware decoder for 1080p60 on phones; the emulator's
  software dav1d decoder is only practical at 720p and below.
- Windows pinned TLS pairing is opt-in (`--pairing-key-file`). Legacy hosts
  without a pairing code still use unencrypted Compatibility mode.
- Paired OYN2 is encrypted with AES-256-GCM when the host supports it. The
  Android emulator cannot receive host-initiated UDP through its NAT, so
  emulator runs exercise the authenticated receiver setup and then fall back
  to TLS/TCP; real-device UDP remains the hardware validation item.
- Android audio now shares a PTS playout clock with video in `AudioPlayer` and
  `VideoDecoder`, with silence fill and late-packet dropping.
- Audio is still 48 kHz stereo PCM over the TCP control connection. The
  prioritization/PTS fixes remove the observed drop spike, but Opus/AAC and a
  separate jitter-buffered UDP audio stream remain the next bandwidth and
  head-of-line-blocking step.
- `TLS ON` paired sessions use a 50 ms startup playout lead for A/V alignment.
- External-camera glass-to-glass latency measurement requires physical camera
  positioning; only capture-to-present software timing is automated. Run
  `scripts/smoke-real-device.ps1` for the handshake/UDP/decode smoke check, then
  `scripts/latency-flash.ps1` plus `scripts/measure-latency.py` for the objective
  camera and A/V measurement described in `docs/verification/latency-and-fuzz.md`.
- Physical mouse and gamepad paths exist, but this pairing pass used the
  emulator for TLS/video/audio checks rather than re-testing real hardware.
- When moving targetSdk to Android 17 (37), add ACCESS_LOCAL_NETWORK and request
  it at runtime for LAN access.
