# Overnight integration — 23 October 2026

This document records the overnight cross-platform integration work on branch
`integration/ios-nightly`. It is the branch that contains the Windows/Android
work plus the completed iOS/macOS feature branch.

**Current state:** the original integration is on `master` at `75aa2bf`,
tagged `verified-cross-platform-nightly-2026-10-23-final`. The follow-up
Windows pinned TLS pairing and viewer media work is committed on top of it and
tagged `verified-cross-platform-nightly-2026-10-23-pairing`. The iOS simulator
suite passed 9/9, and the Windows/Android checks below passed.

## Follow-up: Windows pinned TLS pairing and viewer media

This pass closed the Windows-only gaps that did not need physical hardware:

- Added the shared `orchardpane-pairing` crate. It mirrors the macOS pinned TLS
  1.3 + `OPA1` design: the Base64 pairing code is exactly 64 bytes (a SHA-256
  certificate fingerprint followed by a 256-bit client token), clients pin the
  leaf certificate, and the token is checked before any OPV1 bytes flow.
- The Windows host accepts `--pairing-key-file <path>`. It creates
  `<path>.identity/` (`host.cert.der`, `private-key.der`) on first use, prints
  the pairing code and fingerprint, accepts only TLS 1.3, and forces paired
  media onto TLS/TCP. OPV2 UDP is rejected when pairing is enabled because
  datagrams are not yet authenticated or encrypted.
- Pairing stays opt-in: the Windows host remains in trusted-LAN Compatibility
  mode unless `--pairing-key-file` is supplied. Legacy TCP and UDP behavior is
  unchanged.
- Bonjour TXT records now carry `security=pinned-tls13|legacy`, `paired`,
  `features=audio,clipboard,displays`, `path`, and `transport=tcp|udp`;
  `OrchardHost` parses them for discovery.
- The Windows viewer gained a pairing field (in-memory only), TLS transport
  labels, host capability parsing, explicit clipboard fetch/copy/send buttons,
  and Web Audio playback scheduled against the video PTS playout clock. Late
  audio (over 80 ms) is dropped; the queue is bounded.
- The TCP reader now forwards OPV1 types 12-15 to the webview as message kinds
  2-5 even when video uses OPV2/UDP, which makes audio and clipboard work in
  legacy UDP sessions too.
- Android gained `PairingKey.kt`, pinned TLS 1.3 + `OPA1`, a `TLS` / `TLS ON`
  button with paste/apply/clear dialog, and intent extras `pairing` or
  `pairingCode`. The code is held in memory only and is never persisted.
  Paired Android sessions use TLS/TCP and disable UDP.

### Evidence

- **Windows viewer ↔ Windows pinned-TLS host:** negotiated `transport=tls`,
  H.264 2560x1440@60, WebCodecs first frame, capabilities `audio, clipboard`,
  and audio stats `1520 played / 0 dropped`.
- **Windows clipboard round trip:** Send delivered 29 bytes to the host
  (`clipboard updated bytes=29`); Fetch returned 30 characters; Copy to PC
  restored the exact host text locally.
- **Android emulator ↔ Windows pinned-TLS host:** logs showed
  `OPA1 pairing authenticated`, H.264 2560x1440@60 decoded continuously, and
  the UI showed `TLS ON` with `TLS/TCP media`.
- **Wrong Android pairing code:** rejected locally with
  `CertificateException: pairing certificate pin mismatch`; the host logged
  `received fatal alert: CertificateUnknown`. The viewer never downgraded to
  plaintext.
- **Legacy regression check (unpaired):** Windows viewer over OPV2/UDP decoded
  2560x1440@60 while audio arrived over TCP (`559 played / 0 dropped`);
  Android unpaired over TCP decoded H.264 2560x1440@60 with the same
  capabilities.
- **Tests:** `orchardpane-pairing` 5/5; workspace tests excluding Tauri
  133 passed, 1 ignored; Tauri 9/9; `cargo fmt --check` clean; UI typecheck and
  lint clean; Android `:app:assembleDebug` successful.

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
- `cargo test -p orchardpane-windows-host`: **5 passed**, keyboard integration
  ignored (requires an interactive desktop).
- `cargo check --workspace --exclude orchardpane-tauri`: clean.
- `cargo check -p orchardpane-tauri`: clean.
- `cargo fmt --all -- --check`: clean.
- Android `:app:assembleDebug`: **successful**.
- iOS generic simulator build: **BUILD SUCCEEDED**.
- `cargo ndk` built `liborchardpane_transport.so` for `x86_64` and
  `arm64-v8a`.

## Remaining gaps

1. **Paired-LAN coverage.** Windows pinned TLS is verified on loopback and
   through the Android emulator NAT. A real phone and a second LAN machine have
   not been exercised, and Windows pairing remains opt-in; the default is still
   trusted-LAN Compatibility mode.
2. **OPV2 on a real Android device.** The emulator NAT cannot receive
   host-initiated UDP; the client correctly falls back to TCP. Real-device LAN
   testing is still needed. Paired sessions intentionally stay on TCP because
   OPV2 datagrams are not authenticated or encrypted.
3. **A/V sync outside the Windows viewer.** The Windows viewer now schedules
   audio on the video PTS timeline. Android still writes PCM through
   `AudioTrack` without a shared media clock, and iOS uses a fixed 150 ms audio
   queue. Porting PTS scheduling to both clients remains.
4. **External-camera glass-to-glass latency.** Capture-to-present software
   timing remains ~14.4 ms; a physical camera filming both displays is needed
   for a true glass-to-glass measurement.
5. **Physical input hardware.** Physical mouse and gamepad injection paths have
   unit/integration coverage, but this pass did not re-verify real hardware.
6. **HDR and 10-bit capture.** Windows capture is still SDR BGRA8.
7. **Paired OPV2.** Datagram authentication/encryption is required before UDP
   can be enabled for pinned-TLS sessions.

## Reproduce the main checks

```powershell
# Windows
cargo test -p orchardpane-pairing
cargo test -p orchardpane-transport
cargo test -p orchardpane-windows-host
cargo test -p orchardpane-tauri
cargo check --workspace --exclude orchardpane-tauri
cargo fmt --all -- --check

# Pinned TLS host: first run creates the identity beside the key file and
# prints the Base64 code. Paste that code into the viewer Pairing field.
$key = "$env:TEMP\orchard-pairing.key"
.\target\debug\orchardpane-win-host.exe --port 5901 --pairing-key-file $key
Get-Content $key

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
