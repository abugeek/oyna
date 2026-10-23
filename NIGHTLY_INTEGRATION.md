# Overnight integration — 23 October 2026

This document records the overnight cross-platform integration work on branch
`integration/ios-nightly`. It is the branch that contains the Windows/Android
work plus the completed iOS/macOS feature branch.

**Final state:** `master` is at `9d2ffed`, tagged
`verified-cross-platform-nightly-2026-10-23`. The iOS simulator suite passed
9/9 on the integrated tree, and the Windows/Android checks below passed.

## What was integrated

- Merged `origin/codex/ios-client-upgrades` into the Windows/Android line.
  The only conflict was `scripts/mock-opv1-host.py`; the enhanced iOS mock
  (audio/clipboard/capabilities/OPV2 and `--codec`) was retained.
- Preserved the Windows NVENC host, Windows viewer, Kotlin/AGP Android work,
  and the iOS SwiftUI/VideoToolbox client in one branch.
- Fixed an iOS reconnect UX bug: a stale "host stopped responding" notice was
  not cleared when a reconnect succeeded.

## Cross-platform host features added

### Windows NVENC host (`crates/windows-host`)

- OPV1 capabilities packet (type 12), requested immediately and via control 20.
- UTF-8 clipboard:
  - type 14 client→host with UTF-8 validation and a 65,536-byte limit;
  - control 23 host→client using the native Windows clipboard APIs.
- WASAPI loopback system audio:
  - default render endpoint, shared mode;
  - mix-format conversion to 48 kHz stereo signed 16-bit PCM;
  - 20 ms type-13 packets with host PTS;
  - advertised through capabilities and controlled by control 21.
- HEVC parameter-set cache: VPS/SPS/PPS are retained across sessions and
  prepended to an IDR that omits them, fixing reconnects after the first
  NVENC session.
- `--log-input` remains available for input diagnostics.

### Android (`android-client`)

- Host capabilities: JSON decoding, audio/clipboard/display state.
- PCM audio output (`AudioTrack`) with mute/unmute and packet dropping under
  pressure.
- Bidirectional clipboard UI and automatic device clipboard copy on fetch.
- Display switching via control 22, with decoder restart on ACK.
- OPV2/UDP through the existing Rust FEC/reorder receiver:
  - optional `android-jni` feature and JNI bridge in
    `crates/orchard-transport/src/android_jni.rs`;
  - native libraries for `x86_64` and `arm64-v8a` via `cargo ndk`;
  - UDP hello fields, native frame ingestion, NACK/feedback control plane;
  - automatic TCP fallback when host-initiated UDP is unreachable.
- HEVC/H.264 codec negotiation and host-rejection fallback.
- Physical mouse: hover, move, primary/secondary/middle buttons, wheel.
- Gamepad: left stick relative motion, right stick scroll, A/B/X clicks,
  D-pad/keyboard path.
- Native build helper: `android-client/build-native.ps1`.

## Verification evidence

### iOS simulator ↔ Windows host

- iOS simulator launched with `--host 192.168.1.5 --port 5901 --legacy
  --autoconnect --diagnostics`.
- Stream: **HEVC 2560×1440 @ 60 fps**, TCP.
- Latest metrics: **825 frames**, ~22 fps, 2.7 Mb/s, RTT ~3.8 ms,
  decode ~11.5 ms, 0 dropped.
- Windows host sent capabilities with audio/clipboard; system speech produced
  **164 audio buffers, 143 played, 3 dropped** on iOS.
- iOS displayed the Windows desktop and the host clipboard menu path is
  advertised.

### iOS simulator ↔ macOS host

- Full merged iOS mock/UI suite passed on the final integrated commit:
  **9/9 tests, 0 failures** (streaming, corruption recovery, HEVC fallback,
  reconnect/stall recovery, discovery, paired audio, UDP video), plus the
  shared Swift tests and Rust transport tests. The suite now clears the stale
  reconnect notice after a successful reconnect.

### Android ↔ macOS Swift mock

- H.264 1280×720@30 video decoded and rendered.
- 48 kHz stereo `AudioTrack` initialized from mock audio.
- Clipboard fetch returned 26 bytes (`OrchardPane mock clipboard`) and copied
  to the device.
- Display switch to “Mock secondary” restarted the stream and continued
  decoding.

### Android ↔ Windows host

- HEVC 2560×1440@61 decoded on the emulator; second session also decoded after
  the parameter-set cache fix.
- Clipboard round trip:
  - host→device: 12 bytes (`win-clip-123`);
  - device→host: 12 bytes, `Get-Clipboard` returned `win-clip-123`.
- Windows speech was captured by WASAPI and played on Android (48 kHz stereo).
- Gamepad `KEYCODE_BUTTON_A` and `_B` arrived at the host as left/right mouse
  clicks at the mapped remote pointer.
- OPV2 UDP hello was accepted (`flags=2`, `transport=1`), then the emulator
  NAT fallback reconnected over TCP; the fallback path decoded normally.

### Build/test result

- `cargo test -p orchardpane-transport`: **44 passed**.
- `cargo test -p orchardpane-windows-host`: **3 passed**, keyboard integration
  ignored (requires an interactive desktop).
- `cargo check --workspace --exclude orchardpane-tauri`: clean.
- `cargo check -p orchardpane-tauri`: clean.
- `cargo fmt --all -- --check`: clean.
- Android `:app:assembleDebug`: **successful**.
- iOS generic simulator build: **BUILD SUCCEEDED**.
- `cargo ndk` built `liborchardpane_transport.so` for `x86_64` and
  `arm64-v8a`.

## Remaining gaps

1. **Windows host TLS pairing/auth.** The Windows host is still trusted-LAN
   Compatibility mode. The macOS host provides pinned TLS 1.3 + OPA1 token.
   Porting that to Windows and the Windows/Android clients is the next large
   security task.
2. **OPV2 on a real Android device.** The emulator’s NAT cannot receive
   host-initiated UDP; the client correctly falls back to TCP. Real-device
   LAN testing is still needed.
3. **Windows viewer audio/clipboard.** The Android/iOS clients now consume
   host audio/clipboard; the Tauri Windows viewer path still uses its existing
   RFB features and does not play OPV1 type-13 audio.
4. **External-camera glass-to-glass latency.** Capture→present software
   timing remains ~14.4 ms; a physical camera filming both displays is needed
   for true glass-to-glass measurement.
5. **A/V sync.** Audio is write-through PCM without a shared media clock.

## Reproduce the main checks

```powershell
# Windows
cargo test -p orchardpane-transport
cargo test -p orchardpane-windows-host
cargo check --workspace --exclude orchardpane-tauri
cargo check -p orchardpane-tauri

# Android native OPV2 + APK
.\android-client\build-native.ps1
cd android-client
$env:ANDROID_HOME="$env:LOCALAPPDATA\Android\Sdk"
.\gradlew.bat :app:assembleDebug
```

```bash
# macOS/iOS
cd ~/projects/orchardpane-nightly
bash ios-client/build.sh
bash macos-host/build.sh
bash ios-client/test-mock.sh <SIMULATOR_UDID>
```
